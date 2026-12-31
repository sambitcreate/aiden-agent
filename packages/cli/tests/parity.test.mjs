import assert from "node:assert/strict";
import fsPromises from "node:fs/promises";
import test, { after } from "node:test";
import {
  mkdtempSync,
  mkdirSync,
  existsSync,
  readFileSync,
  writeFileSync,
  chmodSync,
  rmSync,
  statSync,
  utimesSync,
  renameSync,
  readdirSync,
  openSync,
  closeSync,
  ftruncateSync,
  symlinkSync,
  realpathSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { isAbsolute, join, resolve, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { createServer as createNetServer, createConnection } from "node:net";
import { once } from "node:events";
import { createRequire, syncBuiltinESMExports } from "node:module";
import { request as httpsRequest } from "node:https";
import { DatabaseSync } from "node:sqlite";
import * as api from "../dist/parity-test-api.js";

const pkg = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const temporaryDirs = [];
after(() => {
  for (const dir of temporaryDirs) rmSync(dir, { recursive: true, force: true });
});
function temporary() {
  const dir = mkdtempSync(join(tmpdir(), "aiden-parity-"));
  temporaryDirs.push(dir);
  return dir;
}
function extension(extension) {
  const events = new Map(),
    tools = new Map();
  extension.factory({
    on: (event, handler) => events.set(event, handler),
    registerTool: (tool) => tools.set(tool.name, tool),
  });
  return { events, tools };
}

test("atomic stores serialize mutations, protect credentials, wait for a same-process holder, and refuse corruption", async (t) => {
  const dir = temporary(t),
    file = join(dir, "store.json"),
    store = new api.JsonStore(file, []);
  await Promise.all(
    Array.from({ length: 10 }, (_, i) =>
      store.update((draft) => {
        draft.push(i);
      }),
    ),
  );
  assert.equal((await store.load()).length, 10);
  assert.equal(statSync(file).mode & 0o777, 0o600);
  // A same-process holder makes an async store wait, never claim "another process".
  const release = api.acquireLease(file);
  const waiting = new api.JsonStore(file, []).update((draft) => {
    draft.push("after");
  });
  let settled = false;
  void waiting.finally(() => {
    settled = true;
  });
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(settled, false, "the store waits for the in-process lease");
  release();
  await waiting;
  assert.equal((await store.load()).at(-1), "after");
  writeFileSync(file, "broken");
  await assert.rejects(
    store.update(() => {}),
    /Cannot read/,
  );
  // A save must not silently replace a file nobody can parse.
  await assert.rejects(store.save([]), /Cannot read/);
  assert.equal(readFileSync(file, "utf8"), "broken");
});

test("two JsonStores on one file serialize same-process writes instead of failing or losing entries", async (t) => {
  const file = join(temporary(t), "shared-store.json");
  const left = new api.JsonStore(file, []);
  const right = new api.JsonStore(file, []);
  await Promise.all(
    Array.from({ length: 20 }, (_, i) =>
      (i % 2 === 0 ? left : right).update((draft) => {
        draft.push(i);
      }),
    ),
  );
  const saved = await left.load();
  assert.deepEqual(
    [...saved].sort((a, b) => a - b),
    Array.from({ length: 20 }, (_, i) => i),
  );
});

test("a stale CLI lease cannot be reclaimed by two processes", async (t) => {
  const dir = temporary(t),
    file = join(dir, "shared.json");
  const fixture = join(pkg, "tests", "fixtures", "lease-child.mjs");
  const gate = join(dir, "resume"),
    marker = join(dir, "paused");
  const staleResult = join(dir, "stale-result"),
    firstResult = join(dir, "first-result"),
    secondResult = join(dir, "second-result");
  const children = [];
  const launch = (mode, result) => {
    const child = spawn(process.execPath, [fixture, mode, file, gate, marker, result], {
      stdio: "ignore",
    });
    children.push(child);
    return child;
  };
  const waitForFile = async (name) => {
    const deadline = Date.now() + 20_000;
    for (;;) {
      const value = existsSync(name) ? readFileSync(name, "utf8") : "";
      if (value) return value;
      if (Date.now() > deadline) throw new Error(`Timed out waiting for ${name}`);
      await new Promise((resolveWait) => setTimeout(resolveWait, 10));
    }
  };
  const kill = async (child) => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    const exited = once(child, "exit");
    child.kill("SIGKILL");
    await exited;
  };
  try {
    const stale = launch("plain", staleResult);
    assert.match(await waitForFile(staleResult), /^owned:/);
    await kill(stale);
    launch("pause-reclaim", firstResult);
    await waitForFile(marker);
    launch("plain", secondResult);
    assert.match(await waitForFile(secondResult), /^contended:/);
    writeFileSync(gate, "resume");
    assert.match(await waitForFile(firstResult), /^owned:/);
  } finally {
    writeFileSync(gate, "resume");
    await Promise.all(children.map(kill));
  }
});

test("a failed same-process reacquire keeps the cross-process guard held", async (t) => {
  const dir = temporary(t),
    file = join(dir, "held.json"),
    result = join(dir, "result");
  const release = api.acquireLease(file);
  const child = spawn(
    process.execPath,
    [join(pkg, "tests", "fixtures", "lease-child.mjs"), "plain", file, "", "", result],
    { stdio: "ignore" },
  );
  try {
    assert.throws(() => api.acquireLease(file), /Another Aiden process owns/);
    readFileSync(api.leaseGuardPath(file));
    const deadline = Date.now() + 20_000;
    let outcome = "";
    while (!outcome) {
      if (existsSync(result)) outcome = readFileSync(result, "utf8");
      if (Date.now() > deadline)
        throw new Error("The competing process did not finish acquisition");
      if (!outcome) await new Promise((resolveWait) => setTimeout(resolveWait, 10));
    }
    assert.match(outcome, /^contended:/);
  } finally {
    release();
    if (child.exitCode === null && child.signalCode === null) {
      const exited = once(child, "exit");
      child.kill("SIGKILL");
      await exited;
    }
  }
});

test("CLI new-protocol metadata with a recycled live pid is reclaimable", (t) => {
  const dir = temporary(t),
    file = join(dir, "writer.json"),
    lock = `${file}.lock`;
  mkdirSync(lock);
  api.atomicJson(join(lock, "owner.json"), { pid: process.pid, startedAt: 1 });
  assert.throws(() => api.acquireLease(file), /Another Aiden process owns/);
  api.atomicJson(join(lock, "owner.json"), {
    protocol: "flock-v1",
    pid: process.pid,
    startedAt: 1,
  });
  const release = api.acquireLease(file);
  release();
});

test("acquireLeaseAsync enforces cross-process and same-process exclusivity and reclaims stale flock-v1 metadata", async (t) => {
  const dir = temporary(t),
    file = join(dir, "async-held.json"),
    lock = `${file}.lock`,
    result = join(dir, "result");
  mkdirSync(lock);
  api.atomicJson(join(lock, "owner.json"), { pid: process.pid, startedAt: 1 });
  await assert.rejects(api.acquireLeaseAsync(file), /Another Aiden process owns/);
  // A refused acquisition must not have rewritten or removed the live owner.
  assert.deepEqual(JSON.parse(readFileSync(join(lock, "owner.json"), "utf8")), {
    pid: process.pid,
    startedAt: 1,
  });
  api.atomicJson(join(lock, "owner.json"), {
    protocol: "flock-v1",
    pid: process.pid,
    startedAt: 1,
  });
  const release = await api.acquireLeaseAsync(file);
  try {
    assert.equal(statSync(api.leaseGuardPath(file)).mode & 0o777, 0o600);
    assert.throws(() => api.acquireLease(file), /Another Aiden process owns/);
  } finally {
    await release();
  }
  // A real child process holds the guard: both variants report contention.
  const child = spawn(
    process.execPath,
    [join(pkg, "tests", "fixtures", "lease-child.mjs"), "plain", file, "", "", result],
    { stdio: "ignore" },
  );
  try {
    const deadline = Date.now() + 20_000;
    let outcome = "";
    while (!outcome) {
      if (existsSync(result)) outcome = readFileSync(result, "utf8");
      if (Date.now() > deadline)
        throw new Error("The competing process did not finish acquisition");
      if (!outcome) await new Promise((resolveWait) => setTimeout(resolveWait, 10));
    }
    assert.match(outcome, /^owned:/);
    await assert.rejects(api.acquireLeaseAsync(file), /Another Aiden process owns/);
    assert.throws(() => api.acquireLease(file), /Another Aiden process owns/);
  } finally {
    if (child.exitCode === null && child.signalCode === null) {
      const exited = once(child, "exit");
      child.kill("SIGKILL");
      await exited;
    }
  }
  const reacquired = await api.acquireLeaseAsync(file);
  await reacquired();
});

test("a same-process async lease waits for its holder instead of reporting another process", async (t) => {
  const file = join(temporary(t), "in-process.json");
  const first = await api.acquireLeaseAsync(file);
  let secondAcquired = false;
  const second = api.acquireLeaseAsync(file).then(async (release) => {
    secondAcquired = true;
    await release();
  });
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(secondAcquired, false, "the second lease waits while the first is held");
  await first();
  await second;
  assert.equal(secondAcquired, true);
});

test("acquireLeaseAsync removes a partial lock and frees its guard when owner metadata cannot be written", async (t) => {
  const dir = temporary(t),
    file = join(dir, "rollback.json"),
    lock = `${file}.lock`;
  const nodeFsPromises = createRequire(import.meta.url)("node:fs/promises");
  const { open: originalOpen } = nodeFsPromises;
  t.after(() => {
    nodeFsPromises.open = originalOpen;
    syncBuiltinESMExports();
  });
  nodeFsPromises.open = async (target, flags, ...rest) => {
    if (String(target).startsWith(join(lock, ".owner.json")) && String(target).endsWith(".tmp"))
      throw Object.assign(new Error("I/O error"), { code: "EIO" });
    return originalOpen(target, flags, ...rest);
  };
  syncBuiltinESMExports();
  await assert.rejects(api.acquireLeaseAsync(file), /I\/O error/);
  assert.equal(existsSync(lock), false, "the partially published lock is removed");
  nodeFsPromises.open = originalOpen;
  syncBuiltinESMExports();
  const release = await api.acquireLeaseAsync(file);
  await release();
});

test(
  "a hung lock helper is killed, reported once, and retries do not stack",
  { skip: process.platform === "win32" },
  async (t) => {
    const dir = temporary(t),
      file = join(dir, "hung-helper.json"),
      helper = join(dir, "hung-helper.sh"),
      grandchildFile = join(dir, "grandchild.pid");
    writeFileSync(
      helper,
      '#!/bin/sh\nsleep 300 &\necho $! > "$AIDEN_TEST_GRANDCHILD_PID"\nexec sleep 300\n',
      { mode: 0o755 },
    );
    const previous = process.env.AIDEN_TEST_GRANDCHILD_PID;
    process.env.AIDEN_TEST_GRANDCHILD_PID = grandchildFile;
    let killed = false;
    const killGrandchild = () => {
      if (killed) return;
      killed = true;
      try {
        const pid = Number(readFileSync(grandchildFile, "utf8"));
        if (Number.isSafeInteger(pid) && pid > 0) process.kill(pid, "SIGKILL");
      } catch {
        /* already gone */
      }
    };
    t.after(() => {
      killGrandchild();
      if (previous === undefined) delete process.env.AIDEN_TEST_GRANDCHILD_PID;
      else process.env.AIDEN_TEST_GRANDCHILD_PID = previous;
    });

    const began = Date.now();
    await assert.rejects(
      api.tryAcquireProcessLifetimeLockAsync(file, helper, 100),
      /helper timed out after 100ms/,
    );
    assert.ok(Date.now() - began < 3_000, "the timeout does not wait for the child forever");
    // The helper's background grandchild still holds the guard fd and stdio pipes,
    // so an attempt made now must not spawn a second helper behind them.
    const retryBegan = Date.now();
    await assert.rejects(
      api.tryAcquireProcessLifetimeLockAsync(file, helper, 100),
      /previous lock helper has not exited yet/,
    );
    assert.ok(Date.now() - retryBegan < 1_000, "a retry does not spawn a second helper");

    killGrandchild();
    const helperPath = api.cliLeaseHelperPath();
    const deadline = Date.now() + 5_000;
    for (;;) {
      try {
        const release = await api.tryAcquireProcessLifetimeLockAsync(file, helperPath, 5_000);
        assert.ok(release, "the guard is free after the killed helper's grandchild exits");
        await release();
        break;
      } catch (error) {
        if (!/previous lock helper has not exited yet/.test(String(error)) || Date.now() > deadline)
          throw error;
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
    }
  },
);

test("JsonStore writes compact JSON for machine ledgers and indented JSON for user configs", async (t) => {
  const dir = temporary(t);
  const configFile = join(dir, "config.json");
  const ledgerFile = join(dir, "ledger.json");
  const configStore = new api.JsonStore(configFile, {});
  const ledgerStore = new api.JsonStore(ledgerFile, {}, { compact: true });
  await configStore.save({ enabled: true, nested: { count: 2 } });
  await ledgerStore.save({ enabled: true, nested: { count: 2 } });
  const configText = readFileSync(configFile, "utf8");
  const ledgerText = readFileSync(ledgerFile, "utf8");
  assert.equal(configText.includes("\n  "), true);
  assert.equal(configText.endsWith("\n"), true);
  assert.equal(ledgerText.includes("\n"), false);
  assert.deepEqual(JSON.parse(ledgerText), { enabled: true, nested: { count: 2 } });
  assert.equal(statSync(configFile).mode & 0o777, 0o600);
  assert.equal(statSync(ledgerFile).mode & 0o777, 0o600);

  await api.recordUsage(dir, "chat", {
    role: "assistant",
    provider: "test",
    model: "m1",
    timestamp: Date.UTC(2026, 10, 2, 12),
    stopReason: "stop",
    content: [],
    usage: {
      input: 5,
      output: 3,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 8,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0.01 },
    },
  });
  const usageText = readFileSync(join(dir, "usage.json"), "utf8");
  assert.equal(usageText.includes("\n"), false);
  assert.equal(statSync(join(dir, "usage.json")).mode & 0o777, 0o600);
});

test("accessForAsync and accessForWorkspaceAsync revalidate live disk grants and folder moves", async (t) => {
  const dir = temporary(t);
  const folder = join(dir, "project");
  const moved = join(dir, "project-moved");
  mkdirSync(folder);
  // Workspaces are stored by canonical path; `/var` is a symlink on macOS.
  const folderPath = realpathSync(folder);
  const id = api.workspaceId(folderPath);
  const store = (access) =>
    api.workspaceStore(dir).save([{ id, name: "project", folderPath, access }]);
  await store("full");
  assert.equal(await api.accessForAsync(dir, folder), "full");
  assert.equal(await api.accessForWorkspaceAsync(dir, id), "full");

  await store("none");
  assert.equal(await api.accessForAsync(dir, folder), "none");
  assert.equal(await api.accessForWorkspaceAsync(dir, id), "none");

  await store("full");
  renameSync(folder, moved);
  assert.equal(await api.accessForAsync(dir, folder), "none");
  assert.equal(await api.accessForWorkspaceAsync(dir, id), "none");
});

test("CLI lease reclaims null owner metadata under a free guard", (t) => {
  const dir = temporary(t),
    file = join(dir, "writer.json"),
    lock = `${file}.lock`;
  mkdirSync(lock);
  writeFileSync(join(lock, "owner.json"), "null");
  const release = api.acquireLease(file);
  try {
    assert.equal(JSON.parse(readFileSync(join(lock, "owner.json"), "utf8")).protocol, "flock-v1");
  } finally {
    release();
  }
});

test("daemon approval summaries read like the desktop's without hiding any argument", () => {
  assert.equal(
    api.daemonApprovalSummary("run_command", { command: "npm test" }),
    "Run command: npm test",
  );
  assert.equal(api.daemonApprovalSummary("read_file", { path: "src/a.ts" }), "Read file: src/a.ts");
  assert.equal(api.daemonApprovalSummary("list_dir", { path: "src" }), "List folder: src");
  // The model's plain words ride beside the command (the card shows them); they never replace it.
  assert.equal(
    api.daemonApprovalSummary("run_command", {
      command: "npm test",
      description: "Runs the tests",
    }),
    "Run command: npm test",
  );
  assert.equal(
    api.daemonApprovalSummary("run_command", { command: "npm test", description: 7 }),
    'run_command: {"command":"npm test","description":7}',
  );
  assert.equal(
    api.daemonApprovalSummary("read_file", { path: "a.ts", description: "x" }),
    'read_file: {"path":"a.ts","description":"x"}',
  );
  // Any other argument, tool or shape keeps the exact request.
  assert.equal(
    api.daemonApprovalSummary("run_command", { command: "sleep 9", timeout: 5 }),
    'run_command: {"command":"sleep 9","timeout":5}',
  );
  assert.equal(
    api.daemonApprovalSummary("read_file", { path: "a.ts", offset: 40 }),
    'read_file: {"path":"a.ts","offset":40}',
  );
  assert.equal(api.daemonApprovalSummary("list_dir", {}), "list_dir: {}");
  assert.equal(
    api.daemonApprovalSummary("run_command", { command: "  " }),
    'run_command: {"command":"  "}',
  );
  assert.equal(
    api.daemonApprovalSummary("edit_file", { path: "a.ts", oldText: "a", newText: "b" }),
    'edit_file: {"path":"a.ts","oldText":"a","newText":"b"}',
  );
});

test("portable export and context projection include only the active branch", async (t) => {
  const dir = temporary(t),
    manager = api.SessionManager.inMemory(dir);
  const first = manager.appendMessage({ role: "user", content: "Keep this", timestamp: 100 });
  manager.appendMessage({ role: "user", content: "Abandoned secret", timestamp: 200 });
  manager.branch(first);
  manager.appendMessage({ role: "user", content: "Active branch", timestamp: 300 });
  manager.appendSessionInfo("Test title");
  const target = join(dir, "chat.aiden-chat.json");
  await api.exportSession(manager, target);
  const result = JSON.parse(readFileSync(target, "utf8"));
  assert.equal(result.schema, "aiden.chat.export");
  assert.equal(result.version, 1);
  assert.equal(result.chat.title, "Test title");
  assert.deepEqual(
    result.chat.messages.map((message) => message.content),
    ["Keep this", "Active branch"],
  );
  assert.deepEqual(
    api.liveMessages({ sessionManager: manager }).map((message) => message.content),
    ["Keep this", "Active branch"],
  );
});

test("headless command output survives a pipe when it exceeds the kernel pipe buffer", async (t) => {
  const dir = temporary(t),
    cwd = join(dir, "project");
  mkdirSync(cwd);
  const manager = api.SessionManager.create(cwd, join(dir, "sessions"));
  const preview = "needle " + "x".repeat(1_500_000);
  manager.appendMessage({ role: "user", content: preview, timestamp: 100 });
  const result = spawnSync(
    process.execPath,
    [join(pkg, "dist", "app", "cli.js"), "search", "needle"],
    {
      encoding: "utf8",
      stdio: "pipe",
      maxBuffer: 64 * 1024 * 1024,
      timeout: 60_000,
      env: { ...process.env, AIDEN_CODING_AGENT_DIR: dir, PI_OFFLINE: "1" },
    },
  );
  assert.equal(result.status, 0, result.stderr);
  assert.ok(
    Buffer.byteLength(result.stdout) > 1_500_000,
    `received ${Buffer.byteLength(result.stdout)} bytes`,
  );
  const parsed = JSON.parse(result.stdout);
  assert.equal(parsed.length, 1);
  assert.equal(parsed[0].preview, preview);
});

test("stored keys use authenticated file encryption and separate names", async (t) => {
  const dir = temporary(t),
    credentials = api.insightCredentials(dir);
  await credentials.write("one", "stored-secret");
  assert.equal(await credentials.read("one"), "stored-secret");
  assert.equal(await credentials.read("other"), undefined);
  assert.ok(
    !readFileSync(join(dir, "credentials", "insights.json"), "utf8").includes("stored-secret"),
  );
  await credentials.delete("one");
  assert.equal(await credentials.read("one"), undefined);
});

test("retired insights and Telegram keys and files are deleted, other keys stay, and a second run is harmless", async (t) => {
  const dir = temporary(t),
    credentials = api.insightCredentials(dir),
    original = globalThis.fetch;
  globalThis.fetch = async () => {
    throw new Error("the cleanup must not use the network");
  };
  t.after(() => {
    globalThis.fetch = original;
  });
  await credentials.write("aa", "aa-secret");
  await credentials.write("openrouter", "benchmark-secret");
  await credentials.write("telegram", "bot-secret");
  await credentials.write("mcp:other", "kept-secret");
  // A retired key that no longer decrypts is still removed.
  const file = join(dir, "credentials", "insights.json"),
    stored = JSON.parse(readFileSync(file, "utf8"));
  stored.entries.aa.ciphertext = Buffer.from("not a valid ciphertext").toString("base64");
  writeFileSync(file, JSON.stringify(stored));
  await assert.rejects(credentials.read("aa"));
  writeFileSync(join(dir, "aa-insights.json"), "null\n");
  writeFileSync(join(dir, "openrouter-insights.json"), "{}\n");
  writeFileSync(join(dir, "telegram.json"), "{}\n");
  writeFileSync(join(dir, "telegram-runtime.json"), "{}\n");
  mkdirSync(join(dir, "telegram-owners"));
  writeFileSync(join(dir, "telegram-owners", "default.json"), "{}\n");
  writeFileSync(join(dir, "models-dev.json"), "{}\n");
  await api.cleanUpRetiredData(dir);
  await api.cleanUpRetiredData(dir);
  assert.deepEqual(await credentials.list(), ["mcp:other"]);
  assert.equal(await credentials.read("mcp:other"), "kept-secret");
  for (const name of [
    "aa-insights.json",
    "openrouter-insights.json",
    "telegram.json",
    "telegram-runtime.json",
    "telegram-owners",
  ])
    assert.equal(existsSync(join(dir, name)), false, name);
  assert.equal(existsSync(join(dir, "models-dev.json")), true);
});

test("`aiden insights` is refused as an unknown command", (t) => {
  const dir = temporary(t);
  const result = spawnSync(
    process.execPath,
    [join(pkg, "dist", "app", "cli.js"), "insights", "aa", "fetch"],
    {
      encoding: "utf8",
      stdio: "pipe",
      timeout: 60_000,
      env: {
        ...process.env,
        AIDEN_CODING_AGENT_DIR: dir,
        PI_OFFLINE: "1",
        AIDEN_AA_KEY: "aa-secret",
      },
    },
  );
  assert.equal(result.status, 1);
  assert.equal(result.stdout, "");
  assert.match(result.stderr, /unknown command "insights"/u);
  assert.equal(existsSync(join(dir, "aa-insights.json")), false);
});

test("catalog status never fetches, and model metadata fetch is fixed and credential-free", async (t) => {
  const dir = temporary(t),
    original = globalThis.fetch;
  let calls = 0;
  globalThis.fetch = async (url, options) => {
    calls++;
    assert.equal(url, "https://models.dev/api.json");
    assert.equal(options.credentials, "omit");
    assert.equal(options.redirect, "error");
    assert.deepEqual(options.headers, { accept: "application/json" });
    return new Response(
      JSON.stringify({ openai: { id: "openai", models: { test: { id: "test", name: "Test" } } } }),
    );
  };
  t.after(() => {
    globalThis.fetch = original;
  });
  assert.equal(await api.catalogCommand(dir, ["models-dev", "status"]), null);
  assert.equal(calls, 0);
  await api.catalogCommand(dir, ["models-dev", "fetch"]);
  assert.equal(calls, 1);
  assert.ok(readFileSync(join(dir, "models-dev.json"), "utf8").includes('"schemaVersion": 1'));
});

test("schedule CRUD uses shared validation, preview and persisted state", async (t) => {
  const dir = temporary(t),
    input = join(dir, "input.json");
  writeFileSync(
    input,
    JSON.stringify({
      name: "Review",
      mode: "llm",
      cron: "0 9 * * *",
      timezone: "UTC",
      prompt: "Review the repository",
      permission: "read-only",
      enabled: false,
    }),
  );
  const task = await api.scheduleCommand(dir, ["save", input]);
  assert.equal(task.name, "Review");
  assert.equal(task.enabled, false);
  assert.equal((await api.scheduleCommand(dir, ["list"])).length, 1);
  const status = await api.scheduleCommand(dir, ["status"]);
  assert.equal(status.nextRunAt, null);
  assert.deepEqual(status.overdueTaskIds, []);
  assert.equal(status.pendingRoutineFires, 0);
  assert.equal((await api.scheduleCommand(dir, ["preview", "0 9 * * *", "UTC"])).length, 5);
  // A stray extra word is refused, not ignored: nothing changes.
  for (const args of [
    ["remove", task.id, "now"],
    ["pause", task.id, "{}"],
    ["save", input, "again"],
    ["list", "all"],
  ]) {
    await assert.rejects(
      api.scheduleCommand(dir, args),
      /^Error: Usage: schedule /,
      args.join(" "),
    );
  }
  assert.deepEqual(
    (await api.scheduleCommand(dir, ["list"])).map(({ id, enabled }) => ({ id, enabled })),
    [{ id: task.id, enabled: false }],
  );
  await api.scheduleCommand(dir, ["remove", task.id]);
  assert.deepEqual(await api.scheduleCommand(dir, ["list"]), []);
});

test("administrative script saves bind selection, reject swapped files, and legacy script tasks cannot be resumed", async (t) => {
  const dir = temporary(t),
    workspaceRoot = join(dir, "workspace");
  mkdirSync(join(workspaceRoot, ".aiden/scripts"), { recursive: true });
  const scriptFile = join(workspaceRoot, ".aiden/scripts/report.sh");
  writeFileSync(scriptFile, "printf cli-reviewed");
  const workspace = await api.workspaceCommand(dir, ["add", workspaceRoot]);
  await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
  const input = join(dir, "script-input.json");
  writeFileSync(
    input,
    JSON.stringify({
      name: "Script",
      mode: "script",
      script: "report.sh",
      workspaceId: workspace.id,
      cron: "0 9 * * *",
      timezone: "UTC",
      permission: "full",
      enabled: false,
    }),
  );
  const reviewed = await api.scheduleCommand(dir, ["save", input]);
  assert.equal(reviewed.scriptBinding.location, "workspace");
  assert.equal(reviewed.scriptBinding.environment, "agent-shell-v1");
  const okRun = await api.scheduleCommand(dir, ["run", reviewed.id]);
  assert.equal(okRun.result, "success");
  assert.equal(okRun.output, "cli-reviewed");
  // The reviewed file is unchanged, so the task can be turned on and off.
  assert.equal((await api.scheduleCommand(dir, ["resume", reviewed.id])).enabled, true);
  assert.equal((await api.scheduleCommand(dir, ["pause", reviewed.id])).enabled, false);
  // Replacing the file with a new inode must refuse to run until saved again.
  const oldPath = `${scriptFile}.old`;
  renameSync(scriptFile, oldPath);
  writeFileSync(scriptFile, "printf cli-replaced");
  const refusedRun = await api.scheduleCommand(dir, ["run", reviewed.id]);
  assert.equal(refusedRun.result, "error");
  assert.match(refusedRun.error, /Review and save/);
  // Resume rechecks the file identity too: the replaced script stays paused.
  await assert.rejects(api.scheduleCommand(dir, ["resume", reviewed.id]), /Review and save/);
  assert.equal((await api.scheduleCommand(dir, ["list"]))[0].enabled, false);
  // Legacy unbound persisted tasks load paused and cannot be resumed.
  const persisted = JSON.parse(readFileSync(join(dir, "schedules.json"), "utf8"));
  const persistedTasks = Array.isArray(persisted) ? persisted : persisted.tasks;
  delete persistedTasks[0].scriptBinding;
  persistedTasks[0].enabled = true;
  writeFileSync(join(dir, "schedules.json"), JSON.stringify(persisted));
  const [legacy] = await api.scheduleCommand(dir, ["list"]);
  assert.equal(legacy.enabled, false);
  assert.equal(legacy.script, "report.sh");
  assert.match(legacy.lastError, /Review and save/);
  await assert.rejects(api.scheduleCommand(dir, ["resume", legacy.id]), /Review and save/);
});

test("the server refuses a task that runs when something changes, from a link or from a connected app, and saves nothing", async (t) => {
  const dir = temporary(t),
    input = join(dir, "input.json");
  for (const trigger of [
    { kind: "watch", source: { type: "url", url: "https://example.com/status" }, everyMinutes: 15 },
    { kind: "webhook", gapMinutes: 5 },
    {
      kind: "connector",
      everyMinutes: 15,
      condition: { kind: "email", unreadOnly: true },
      source: { providerLabel: "Mail", accountLabel: "Work", resourceLabel: "Inbox" },
    },
  ]) {
    writeFileSync(
      input,
      JSON.stringify({
        name: "Status",
        mode: "llm",
        cron: "",
        timezone: "UTC",
        prompt: "Tell me what changed",
        permission: "read-only",
        trigger,
      }),
    );
    await assert.rejects(
      api.scheduleCommand(dir, ["save", input]),
      /run in the desktop app only/u,
      trigger.kind,
    );
  }
  // The scheduler the Remote API saves through refuses it the same way.
  const scheduler = api.createCliScheduler(dir);
  await assert.rejects(
    scheduler.service.save({
      name: "Status",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Tell me what changed",
      permission: "read-only",
      trigger: { kind: "webhook", gapMinutes: 5 },
    }),
    /run in the desktop app only/u,
  );
  assert.deepEqual(await api.scheduleCommand(dir, ["list"]), []);
});

test("codemode watch wake limiter persists reservations before delivery, survives crash restarts, and refunds known failures", async (t) => {
  const dir = temporary(t);
  const statePath = join(dir, "schedule-codemode-state.json");
  const openLimiter = () => api.createCliCodemodeWakeLimiter(new api.JsonStore(statePath, {}));

  const t0 = Date.UTC(2026, 5, 10, 12, 0, 0);
  const first = await openLimiter().reserve("task-1", t0);
  assert.equal(first.admitted, true);
  assert.equal(first.nextRunsToday, 1);

  // Simulated crash right after delivery starts/completes, before commitState runs:
  // a restarted daemon reading disk must still enforce the 5-minute gap and count.
  const afterCrash = await openLimiter().reserve("task-1", t0 + 60_000);
  assert.equal(afterCrash.admitted, false);

  // After 5 minutes, the next wake is admitted as #2.
  const second = await openLimiter().reserve("task-1", t0 + 5 * 60_000);
  assert.equal(second.admitted, true);
  assert.equal(second.nextRunsToday, 2);

  // A known delivery failure refunds reservation #2 while preserving wake #1.
  await openLimiter().refund("task-1", second);
  const retryAfterRefund = await openLimiter().reserve("task-1", t0 + 5 * 60_000 + 1_000);
  assert.equal(retryAfterRefund.admitted, true);
  assert.equal(retryAfterRefund.nextRunsToday, 2);

  // Commit state preserves the durable limiter metadata on disk.
  await openLimiter().commitState("task-1", { hasState: true, state: { cursor: 2 } });
  const saved = JSON.parse(readFileSync(statePath, "utf8"));
  assert.deepEqual(saved["task-1"].state, { cursor: 2 });
  assert.equal(saved["task-1"].runsToday, 2);
  assert.equal(saved["task-1"].lastWakeAt, t0 + 5 * 60_000 + 1_000);

  // Reaching the 48/day cap blocks wake #49 across a restart, and resets next day.
  saved["task-1"].runsToday = 48;
  writeFileSync(statePath, JSON.stringify(saved));
  const blockedAtCap = await openLimiter().reserve("task-1", t0 + 15 * 60_000);
  assert.equal(blockedAtCap.admitted, false);
  const nextDay = await openLimiter().reserve("task-1", t0 + 26 * 60 * 60_000);
  assert.equal(nextDay.admitted, true);
  assert.equal(nextDay.nextRunsToday, 1);
});

test("CLI JsonStore enforces version 1 envelopes, .last-good recovery, .v1 isolation, and corrupt-write guards", async (t) => {
  const root = temporary(t);
  const statePath = join(root, "schedule-codemode-state.json");

  // 1. Legacy unversioned CodemodeStateMap migrates transparently to v1 envelope.
  writeFileSync(
    statePath,
    JSON.stringify({ "task-1": { runs: 3, updatedAt: 1000, state: { cursor: 7 } } }),
  );
  const store = api.createCliCodemodeStateStore(statePath);
  const limiter = api.createCliCodemodeWakeLimiter(store);
  await limiter.commitState("task-1", { hasState: true, state: { cursor: 8 } });
  const upgraded = JSON.parse(readFileSync(statePath, "utf8"));
  assert.equal(upgraded.version, 1);
  assert.equal(upgraded.entries["task-1"]?.runs, 4);
  assert.deepEqual(upgraded.entries["task-1"]?.state, { cursor: 8 });
  assert.equal(existsSync(`${statePath}.last-good`), true);

  // 2. Corrupt primary restores from `.last-good`.
  writeFileSync(statePath, "not valid json!!!");
  const restored = await api.createCliCodemodeStateStore(statePath).load();
  assert.equal(restored.version, 1);
  assert.equal(restored.entries["task-1"]?.runs, 4);

  // 3. Corrupt primary with no backup rejects writes.
  const corruptDir = temporary(t);
  const corruptFile = join(corruptDir, "schedule-codemode-state.json");
  writeFileSync(corruptFile, "{bad");
  const corruptStore = api.createCliCodemodeStateStore(corruptFile);
  await assert.rejects(() => corruptStore.save({ version: 1, entries: {} }), {
    name: "JsonStoreCorruptWriteError",
  });

  // 4. Future v2 file routes writes to `.v1` without modifying primary and fires onFallbackIsolated.
  const futureDir = temporary(t);
  const futureFile = join(futureDir, "schedule-codemode-state.json");
  const v2Raw = JSON.stringify({ version: 2, entries: { future: { runs: 9, updatedAt: 9 } } });
  writeFileSync(futureFile, v2Raw);
  const isolatedWarnings = [];
  const v1Store = new api.JsonStore(
    futureFile,
    { version: 1, entries: {} },
    {
      maxBytes: 4 * 1024 * 1024,
      preserveCorruptFile: true,
      lastGoodBackup: true,
      schemaVersion: 1,
      getSchemaVersion: (value) =>
        value && typeof value === "object" && Number.isSafeInteger(value.version)
          ? value.version
          : null,
      onFallbackIsolated: (info) => isolatedWarnings.push(info),
    },
  );
  assert.equal(await v1Store.isFallbackIsolated(), true);
  assert.deepEqual(isolatedWarnings, [
    {
      primaryPath: futureFile,
      isolatedPath: `${futureFile}.v1`,
      detectedVersion: 2,
      supportedVersion: 1,
    },
  ]);
  await v1Store.save({ version: 1, entries: { local: { runs: 1, updatedAt: 1 } } });
  assert.equal(readFileSync(futureFile, "utf8"), v2Raw);
  assert.equal(existsSync(`${futureFile}.v1`), true);

  // 5. Oversized primary file (EFBIG) must NOT roll back to `.last-good` or overwrite primary.
  const efbigDir = temporary(t);
  const efbigFile = join(efbigDir, "tiny-oversized.json");
  const backupPayload = JSON.stringify({ version: 1, tasks: ["stale-backup"] });
  const oversizedPayload = JSON.stringify({ version: 1, tasks: ["x".repeat(300)] });
  writeFileSync(`${efbigFile}.last-good`, backupPayload);
  writeFileSync(efbigFile, oversizedPayload);
  const efbigStore = new api.JsonStore(
    efbigFile,
    { version: 1, tasks: [] },
    {
      maxBytes: 128,
      preserveCorruptFile: true,
      rejectCorruptWrite: true,
      lastGoodBackup: true,
    },
  );
  const efbigLoaded = await efbigStore.load();
  assert.deepEqual(efbigLoaded.tasks, []);
  assert.equal(await efbigStore.loadedFromCorruptFile(), true);
  assert.equal(readFileSync(efbigFile, "utf8"), oversizedPayload);
  await assert.rejects(() => efbigStore.save({ version: 1, tasks: [] }), {
    name: "JsonStoreCorruptWriteError",
  });

  // 6. Enforce maxBytes on CLI JsonStore write.
  const tinyStore = new api.JsonStore(
    join(temporary(t), "tiny.json"),
    { version: 1, tasks: [] },
    { maxBytes: 48, rejectUnsafeWrite: true },
  );
  await assert.rejects(() => tinyStore.save({ version: 1, tasks: ["x".repeat(120)] }), {
    name: "JsonStoreUnsafeWriteError",
  });
});

test(
  "daemon lifecycle and control refuse unsafe existing directories before touching their contents",
  { skip: process.platform === "win32" },
  async (t) => {
    const base = temporary(t),
      unsafe = join(base, "shared");
    mkdirSync(unsafe, { mode: 0o777 });
    chmodSync(unsafe, 0o777);
    const marker = join(unsafe, "serve.sock");
    writeFileSync(marker, "preserve existing object");
    assert.throws(() => api.daemonStatus(unsafe), /storage must be a private/u);
    assert.throws(() => api.recoverStaleServeLease(unsafe), /storage must be a private/u);
    await assert.rejects(
      api.remoteDaemonCommand(unsafe, "workspace", ["list"]),
      /storage must be a private/u,
    );
    await assert.rejects(
      api.serve(unsafe, new AbortController().signal),
      /storage must be a private/u,
    );
    await assert.rejects(api.startDaemon(unsafe), /storage must be a private/u);
    await assert.rejects(api.stopDaemon(unsafe), /storage must be a private/u);
    assert.equal(readFileSync(marker, "utf8"), "preserve existing object");
    assert.equal(
      statSync(unsafe).mode & 0o777,
      0o777,
      "unsafe configured roots require deliberate repair",
    );
    const alias = join(base, "alias");
    symlinkSync(unsafe, alias);
    await assert.rejects(
      api.serve(alias, new AbortController().signal),
      /storage must be a private/u,
    );
    const missing = join(base, "new-private");
    assert.equal(api.daemonStatus(missing).running, false);
    assert.equal(statSync(missing).mode & 0o777, 0o700);
  },
);

test("serve routes concurrent CLI commands and releases its lease on shutdown", async (t) => {
  const dir = temporary(t),
    controller = new AbortController();
  const ready = Promise.withResolvers();
  const promise = api.serve(dir, controller.signal, { onReady: ready.resolve });
  void promise.catch(ready.reject);
  t.after(async () => {
    controller.abort();
    await promise;
  });
  await ready.promise;
  assert.deepEqual(await api.scheduleCommand(dir, ["list"]), []);
  controller.abort();
  await promise;
  const release = api.acquireLease(join(dir, "serve"));
  release();
});

test("daemon control socket decodes multi-byte UTF-8 split across chunks on both sides", async (t) => {
  // Client side: a fake daemon streams a 2-byte-character reply in odd-sized chunks.
  const fake = temporary(t);
  const text = "é".repeat(300_000);
  const server = createNetServer((socket) => {
    socket.on("data", () => {
      const bytes = Buffer.from(JSON.stringify({ result: { text } }) + "\n", "utf8");
      let offset = 0;
      const step = () => {
        if (offset >= bytes.length) {
          socket.end();
          return;
        }
        const next = Math.min(bytes.length, offset + 65_537);
        socket.write(bytes.subarray(offset, next), step);
        offset = next;
      };
      step();
    });
  });
  await new Promise((resolve) => server.listen(api.daemonSocket(fake), resolve));
  t.after(() => new Promise((resolve) => server.close(resolve)));
  const received = await api.remoteDaemonCommand(fake, "schedule", ["list"]);
  assert.equal(received.text.includes("\uFFFD"), false);
  assert.equal(received.text, text);

  // Server side: a request whose non-ASCII argument straddles two socket writes.
  const dir = temporary(t),
    controller = new AbortController();
  const ready = Promise.withResolvers();
  const promise = api.serve(dir, controller.signal, { onReady: ready.resolve });
  void promise.catch(ready.reject);
  t.after(async () => {
    controller.abort();
    await promise;
  });
  await ready.promise;
  const folder = join(dir, "wörkspace-☕");
  mkdirSync(folder);
  const request = Buffer.from(
    JSON.stringify({ command: "workspace", args: ["add", folder] }) + "\n",
    "utf8",
  );
  const cut = request.indexOf(Buffer.from("☕", "utf8")) + 1; // inside the 3-byte coffee cup
  const reply = await new Promise((resolve, reject) => {
    const socket = createConnection(api.daemonSocket(dir));
    const chunks = [];
    socket.on("error", reject);
    socket.on("data", (chunk) => chunks.push(chunk));
    socket.on("end", () => resolve(JSON.parse(Buffer.concat(chunks).toString("utf8"))));
    socket.on("connect", () =>
      socket.write(request.subarray(0, cut), () =>
        setTimeout(() => socket.write(request.subarray(cut)), 20),
      ),
    );
  });
  assert.equal(reply.error, undefined, JSON.stringify(reply));
  const listed = await api.remoteDaemonCommand(dir, "workspace", ["list"]);
  assert.ok(
    listed.some((workspace) => workspace.folderPath.endsWith("wörkspace-☕")),
    JSON.stringify(listed),
  );
});

test("foreground serve recovers a legacy stale lease naming a recycled foreign pid", async (t) => {
  const dir = temporary(t),
    lock = join(dir, "serve.lock");
  const foreign = spawn("sleep", ["30"]);
  t.after(() => {
    try {
      foreign.kill("SIGKILL");
    } catch {
      /* already gone */
    }
  });
  await once(foreign, "spawn");
  mkdirSync(lock);
  api.atomicJson(join(lock, "owner.json"), { pid: foreign.pid, startedAt: 1 });
  writeFileSync(api.daemonSocket(dir), "stale socket");
  const controller = new AbortController();
  const ready = Promise.withResolvers();
  const serving = api.serve(dir, controller.signal, { onReady: ready.resolve });
  void serving.catch(ready.reject);
  try {
    await ready.promise;
    assert.equal(
      statSync(api.daemonSocket(dir)).isSocket(),
      true,
      "foreground serve should replace the stale socket",
    );
    assert.equal(api.pidAlive(foreign.pid), true, "recovery must not signal the foreign process");
    assert.equal(JSON.parse(readFileSync(join(lock, "owner.json"), "utf8")).pid, process.pid);
  } finally {
    controller.abort();
    await serving.catch(() => undefined);
  }
});

test("serve lifecycle recovers stale leases and never signals a recycled PID", async (t) => {
  const dir = temporary(t);
  assert.equal(api.daemonStatus(dir).running, false);
  await assert.rejects(api.stopDaemon(dir), /not running/);

  // A lock whose owner PID is dead is reclaimed.
  mkdirSync(join(dir, "serve.lock"), { recursive: true });
  const dead = spawnSync(process.execPath, ["-e", "0"]).pid;
  api.atomicJson(join(dir, "serve.lock", "owner.json"), { pid: dead, startedAt: Date.now() });
  assert.equal(api.recoverStaleServeLease(dir), true);
  assert.equal(existsSync(join(dir, "serve.lock")), false);

  // A live Aiden process that is NOT the daemon (e.g. a `schedule` fallback
  // command, or this test runner) is a legitimate lock holder: status reports
  // not-running, stop refuses without clearing, and recovery leaves it alone.
  mkdirSync(join(dir, "serve.lock"), { recursive: true });
  api.atomicJson(join(dir, "serve.lock", "owner.json"), {
    pid: process.pid,
    startedAt: Date.now(),
  });
  assert.equal(api.daemonStatus(dir).running, false);
  await assert.rejects(api.stopDaemon(dir), /not the daemon/);
  assert.equal(existsSync(join(dir, "serve.lock")), true);
  assert.equal(api.recoverStaleServeLease(dir), false);
  rmSync(join(dir, "serve.lock"), { recursive: true, force: true });

  // A live PID whose command line is not this CLI at all is a recycled PID:
  // the lock is cleared without ever signaling the foreign process.
  const foreign = spawn("sleep", ["30"]);
  t.after(() => {
    try {
      foreign.kill("SIGKILL");
    } catch {
      /* already gone */
    }
  });
  await new Promise((resolve) => foreign.once("spawn", resolve));
  mkdirSync(join(dir, "serve.lock"), { recursive: true });
  api.atomicJson(join(dir, "serve.lock", "owner.json"), {
    pid: foreign.pid,
    startedAt: Date.now(),
  });
  await assert.rejects(api.stopDaemon(dir), /not running/);
  assert.equal(existsSync(join(dir, "serve.lock")), false);
  assert.equal(api.pidAlive(foreign.pid), true);

  // Corrupt owner.json and non-positive PIDs are treated as dead owners.
  mkdirSync(join(dir, "serve.lock"), { recursive: true });
  writeFileSync(join(dir, "serve.lock", "owner.json"), "{not json");
  // A just-created lock may be mid-acquire; age it past the fresh-lock grace.
  const past = new Date(Date.now() - 10_000);
  utimesSync(join(dir, "serve.lock"), past, past);
  assert.equal(api.recoverStaleServeLease(dir), true);
  assert.equal(existsSync(join(dir, "serve.lock")), false);
  mkdirSync(join(dir, "serve.lock"), { recursive: true });
  api.atomicJson(join(dir, "serve.lock", "owner.json"), { pid: 0, startedAt: Date.now() });
  utimesSync(join(dir, "serve.lock"), past, past);
  assert.equal(api.recoverStaleServeLease(dir), true);
  assert.equal(api.pidAlive(process.pid), true);
});

test("serve cleanup cannot remove a replacement owner or socket", async (t) => {
  const dir = temporary(t),
    resource = join(dir, "serve");
  const dead = spawnSync(process.execPath, ["-e", "0"]).pid;
  mkdirSync(`${resource}.lock`, { recursive: true });
  api.atomicJson(join(`${resource}.lock`, "owner.json"), { pid: dead, startedAt: 1 });
  writeFileSync(api.daemonSocket(dir), "stale socket");
  const nodeFs = createRequire(import.meta.url)("node:fs");
  const originalRemove = nodeFs.rmSync;
  let attempted = false;
  nodeFs.rmSync = (target, ...args) => {
    if (target === `${resource}.lock`) {
      attempted = true;
      assert.throws(() => api.acquireLease(resource), /Another Aiden process owns/);
    }
    return originalRemove(target, ...args);
  };
  syncBuiltinESMExports();
  try {
    assert.equal(api.recoverStaleServeLease(dir), true);
  } finally {
    nodeFs.rmSync = originalRemove;
    syncBuiltinESMExports();
  }
  assert.equal(attempted, true);
  const release = api.acquireLease(resource);
  writeFileSync(api.daemonSocket(dir), "replacement socket");
  try {
    assert.equal(api.recoverStaleServeLease(dir), false);
    assert.equal(readFileSync(api.daemonSocket(dir), "utf8"), "replacement socket");
    assert.equal(
      JSON.parse(readFileSync(join(`${resource}.lock`, "owner.json"), "utf8")).pid,
      process.pid,
    );
  } finally {
    release();
  }
});

test("serve status clears retired new-protocol metadata despite a recycled live pid", (t) => {
  const dir = temporary(t),
    lock = join(dir, "serve.lock");
  mkdirSync(lock);
  api.atomicJson(join(lock, "owner.json"), {
    protocol: "flock-v1",
    pid: process.pid,
    startedAt: 1,
    token: "retired",
  });
  writeFileSync(api.daemonSocket(dir), "retired socket");
  assert.equal(api.daemonStatus(dir).running, false);
  assert.equal(existsSync(lock), false);
  assert.equal(existsSync(api.daemonSocket(dir)), false);
});

test("serve lifecycle identifies a live daemon by its recorded argv", async (t) => {
  const dir = temporary(t);
  // A real child whose argv ends in `serve`, recorded verbatim in owner.json
  // the way acquireLease does — classification must not depend on how THIS
  // checker process was launched.
  const fixture = join(dir, "fake-serve.mjs");
  writeFileSync(fixture, `setInterval(() => {}, 1e9);`);
  const child = spawn(process.execPath, [fixture, "serve"], { stdio: "ignore" });
  t.after(() => {
    try {
      child.kill("SIGKILL");
    } catch {
      /* already gone */
    }
  });
  await new Promise((resolve) => child.once("spawn", resolve));
  mkdirSync(join(dir, "serve.lock"), { recursive: true });
  api.atomicJson(join(dir, "serve.lock", "owner.json"), {
    pid: child.pid,
    argv: [process.execPath, fixture, "serve"],
    startedAt: Date.now(),
  });
  writeFileSync(api.daemonSocket(dir), "");
  assert.equal(api.daemonStatus(dir).running, true);
  assert.equal(api.recoverStaleServeLease(dir), false);
  // stopDaemon signals the recorded daemon and clears its artifacts once dead.
  const stopped = await api.stopDaemon(dir, 5_000);
  assert.equal(stopped.stopped, true);
  assert.equal(api.pidAlive(child.pid), false);
  assert.equal(existsSync(join(dir, "serve.lock")), false);
});

/**
 * A `serve` whose shutdown never finishes, holding a helper (a `tee`, the Remote
 * advertiser) in its process group and a stdio MCP server, started through the
 * real transport, in a group of its own. The server outlives a closed stdin.
 */
async function stuckServe(t, { detached }) {
  const dir = temporary(t),
    fixture = join(dir, "stuck-serve.mjs"),
    pids = join(dir, "pids.json");
  // The lease directory exists before the daemon records its MCP groups in it, as acquireLease leaves it.
  mkdirSync(join(dir, "serve.lock"), { recursive: true });
  const stubborn =
    "process.on('SIGTERM', () => {}); process.stdin.resume(); process.stdin.on('end', () => {}); setInterval(() => {}, 1e9);";
  writeFileSync(
    fixture,
    `import { spawn } from "node:child_process"; import { renameSync, writeFileSync } from "node:fs";
import * as api from ${JSON.stringify(join(pkg, "dist/parity-test-api.js"))};
process.on("SIGTERM", () => {});
const helper = spawn(process.execPath, ["-e", "setInterval(() => {}, 1e9)"], { stdio: "ignore" });
api.recordServeMcpGroups(${JSON.stringify(dir)});
const transport = api.createMcpStdioTransport({ command: process.execPath, args: ["-e", ${JSON.stringify(stubborn)}], stderr: "pipe" });
await transport.start();
// Written aside and renamed in, so the test never reads a half-written file.
writeFileSync(${JSON.stringify(pids + ".tmp")}, JSON.stringify({ helper: helper.pid, mcp: transport.pid }));
renameSync(${JSON.stringify(pids + ".tmp")}, ${JSON.stringify(pids)});
setInterval(() => {}, 1e9);`,
  );
  // Its own group either way, so the test can clean up; only owner.json says whether startDaemon spawned it.
  const child = spawn(process.execPath, [fixture, "serve"], { stdio: "ignore", detached: true });
  let started;
  t.after(() => {
    for (const pid of [child.pid, started?.helper, started?.mcp]) {
      try {
        process.kill(-pid, "SIGKILL");
      } catch {
        /* already gone */
      }
    }
  });
  const ready = Date.now() + 10_000;
  while (!existsSync(pids) && Date.now() < ready)
    await new Promise((resolve) => setTimeout(resolve, 25));
  started = JSON.parse(readFileSync(pids, "utf8"));
  api.atomicJson(join(dir, "serve.lock", "owner.json"), {
    ...(detached ? { detached: true } : {}),
    pid: child.pid,
    argv: [process.execPath, fixture, "serve"],
    startedAt: Date.now(),
  });
  writeFileSync(api.daemonSocket(dir), "");
  return { dir, pid: child.pid, ...started };
}

/**
 * Whether a process is still running. An orphan killed in a container whose PID 1
 * never reaps it stays a zombie, which `kill(pid, 0)` still reports, so a
 * zombie counts as gone.
 */
function running(pid) {
  if (!api.pidAlive(pid)) return false;
  const state = spawnSync("ps", ["-o", "stat=", "-p", String(pid)], { encoding: "utf8" });
  return state.status === 0 && state.stdout.trim() !== "" && !state.stdout.trim().startsWith("Z");
}

async function waitUntilStopped(pid) {
  const deadline = Date.now() + 5_000;
  while (running(pid) && Date.now() < deadline)
    await new Promise((resolve) => setTimeout(resolve, 25));
  return !running(pid);
}

test(
  "serve stop force-stops a background daemon stuck in shutdown along with its process group and MCP servers",
  { skip: process.platform === "win32" },
  async (t) => {
    const { dir, pid, helper, mcp } = await stuckServe(t, { detached: true });
    assert.notEqual(mcp, undefined);
    assert.deepEqual(await api.stopDaemon(dir, 1_000), { stopped: true, pid, forced: true });
    assert.equal(await waitUntilStopped(pid), true);
    assert.equal(await waitUntilStopped(helper), true, "the daemon's helper must not be orphaned");
    assert.equal(await waitUntilStopped(mcp), true, "the daemon's MCP server must not be orphaned");
    assert.equal(existsSync(join(dir, "serve.lock")), false);
  },
);

test(
  "serve stop force-stops only the serve process and its MCP servers of a stuck foreground serve, sparing its shell job",
  { skip: process.platform === "win32" },
  async (t) => {
    const { dir, pid, helper, mcp } = await stuckServe(t, { detached: false });
    assert.deepEqual(await api.stopDaemon(dir, 1_000), { stopped: true, pid, forced: true });
    assert.equal(await waitUntilStopped(pid), true);
    assert.equal(await waitUntilStopped(mcp), true, "the serve's MCP server must not be orphaned");
    assert.equal(running(helper), true, "a process sharing the foreground serve's group survives");
    assert.equal(existsSync(join(dir, "serve.lock")), false);
  },
);

test("MCP validates transports and redacts configured secrets from listing", async (t) => {
  const dir = temporary(t),
    file = join(dir, "server.json");
  assert.throws(
    () =>
      api.validateMcpServer({
        id: "remote",
        name: "Remote",
        transport: "http",
        url: "http://example.com",
        enabled: true,
      }),
    /HTTPS/,
  );
  assert.throws(
    () =>
      api.validateMcpServer({
        id: "../remote",
        name: "Remote",
        transport: "stdio",
        command: "node",
        enabled: true,
      }),
    /server id must/,
  );
  for (const id of [undefined, 123, null])
    assert.throws(
      () =>
        api.validateMcpServer({
          id,
          name: "Remote",
          transport: "stdio",
          command: "node",
          enabled: true,
        }),
      /string id/,
    );
  for (const id of ["+remote", "-remote"])
    assert.throws(
      () =>
        api.validateMcpServer({
          id,
          name: "Remote",
          transport: "stdio",
          command: "node",
          enabled: true,
        }),
      /cannot begin with/,
    );
  assert.throws(
    () =>
      api.validateMcpServer({
        id: "remote",
        name: "-Remote",
        transport: "stdio",
        command: "node",
        enabled: true,
      }),
    /name cannot begin with/,
  );
  assert.throws(
    () => api.validateMcpServer({ id: "remote", name: "Remote", transport: "http", enabled: true }),
    /needs a url/,
  );
  assert.throws(
    () =>
      api.validateMcpServer({
        id: "remote",
        name: "Remote",
        transport: "http",
        url: "not a url",
        enabled: true,
      }),
    /not a valid URL/,
  );
  assert.throws(
    () =>
      api.validateMcpServer({
        id: "remote",
        name: "Remote",
        transport: "sse",
        url: "https://example.com/sse",
        enabled: true,
      }),
    /Unknown MCP transport/,
  );
  writeFileSync(
    file,
    JSON.stringify({
      id: "local",
      name: "Local",
      transport: "stdio",
      command: "node",
      enabled: false,
      env: { SECRET: "do-not-list" },
    }),
  );
  await api.mcpCommand(dir, ["add", file]);
  const listed = await api.mcpCommand(dir, ["list"]);
  assert.equal(listed.length, 1);
  assert.ok(!JSON.stringify(listed).includes("do-not-list"));
  await api.mcpCommand(dir, ["remove", "local"]);
  assert.deepEqual(await api.mcpCommand(dir, ["list"]), []);
});

test("CLI Composio offers one service and follows vendor operations while revoked keys fence old tools", async (t) => {
  const dir = temporary(t);
  const server = {
    id: "preset-composio",
    presetId: "composio",
    name: "Composio",
    transport: "http",
    url: "https://connect.composio.dev/mcp",
    enabled: true,
    headers: { "x-consumer-api-key": "synthetic-consumer-key" },
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [server]);
  const raw = (name, field) => ({
    name,
    inputSchema: {
      type: "object",
      properties: { [field]: { type: "string" } },
      required: [field],
      additionalProperties: false,
    },
  });
  let tools = [raw("COMPOSIO_SEARCH_TOOLS", "query")];
  const calls = [];
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async (input, init) => {
    const request = new Request(input, init);
    assert.equal(
      request.url,
      server.url,
      "this synthetic transport never reaches another endpoint",
    );
    if (request.method !== "POST") return new Response(null, { status: 405 });
    const message = await request.json();
    if (message.id === undefined) return new Response(null, { status: 202 });
    let result;
    if (message.method === "initialize")
      result = {
        protocolVersion: message.params.protocolVersion,
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: "Synthetic Composio", version: "1" },
      };
    else if (message.method === "tools/list") result = { tools };
    else if (message.method === "tools/call") {
      calls.push(message.params.name);
      result = {
        content: [{ type: "text", text: `Answer ${Object.values(message.params.arguments)[0]}` }],
      };
    } else throw new Error(`Unexpected synthetic method ${message.method}`);
    return new Response(JSON.stringify({ jsonrpc: "2.0", id: message.id, result }), {
      headers: { "content-type": "application/json" },
    });
  };
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  const inventory = await pool.inspectTools(server);
  assert.deepEqual(
    inventory.map((tool) => tool.name),
    ["composio"],
  );
  const offered = await pool.agentTools(server);
  assert.equal(offered.length, 1);
  assert.equal(offered[0].name, "composio");
  assert.match(
    JSON.stringify(
      await offered[0].execute("first", {
        action: "call",
        tool: "COMPOSIO_SEARCH_TOOLS",
        arguments: { query: "mail" },
      }),
    ),
    /Answer mail/,
  );
  tools = [raw("COMPOSIO_GET_TOOL_SCHEMAS", "slug")];
  await assert.rejects(
    offered[0].execute("removed", {
      action: "call",
      tool: "COMPOSIO_SEARCH_TOOLS",
      arguments: { query: "mail" },
    }),
    /no longer enabled/,
  );
  assert.match(
    JSON.stringify(
      await offered[0].execute("current", {
        action: "call",
        tool: "COMPOSIO_GET_TOOL_SCHEMAS",
        arguments: { slug: "calendar" },
      }),
    ),
    /Answer calendar/,
  );
  api.atomicJson(join(dir, "aiden-mcp.json"), [
    { ...server, headers: { "x-consumer-api-key": "rotated-synthetic-consumer-key" } },
  ]);
  await assert.rejects(
    offered[0].execute("revoked", { action: "describe" }),
    /changed or was disabled/,
  );
  assert.deepEqual(calls, ["COMPOSIO_SEARCH_TOOLS", "COMPOSIO_GET_TOOL_SCHEMAS"]);
});

test("MCP presets that need an API key are refused with a server file to add instead", async (t) => {
  const dir = temporary(t);
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async () => {
    throw new Error("Adding a connector must not contact it.");
  };
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  for (const [id, key] of [
    ["github", /GitHub personal access token/],
    ["composio", /Composio API key/],
    ["umami", /Umami Cloud API key/],
  ]) {
    let template;
    await assert.rejects(api.mcpCommand(dir, ["preset", id]), (error) => {
      assert.match(error.message, key);
      assert.match(error.message, /aiden mcp add <file>/);
      template = error.message.slice(error.message.indexOf("{"));
      return true;
    });
    assert.deepEqual(await api.mcpCommand(dir, ["list"]), []);
    // The printed file, with a key filled in, is what `mcp add` takes.
    const file = join(dir, `${id}.json`);
    writeFileSync(file, template.replace("<key>", `synthetic-${id}-key`));
    await api.mcpCommand(dir, ["add", file]);
    const saved = (await api.mcpCommand(dir, ["list"])).find((server) => server.presetId === id);
    assert.ok(saved, `${id} was added from its file`);
    assert.ok(!JSON.stringify(saved).includes(`synthetic-${id}-key`), "list never shows the key");
    await api.mcpCommand(dir, ["remove", saved.id]);
  }
  // A preset that signs in with OAuth is still added from the CLI.
  const oauth = (await api.mcpCommand(dir, ["presets"])).find(
    (preset) => preset.auth.kind === "oauth",
  );
  assert.ok(oauth, "the catalog has an OAuth preset");
  await api.mcpCommand(dir, ["preset", oauth.id]);
  assert.deepEqual(
    (await api.mcpCommand(dir, ["list"])).map((server) => server.presetId),
    [oauth.id],
  );
});

test("MCP presets leave out Mac app connectors, which the desktop app sets up", async (t) => {
  const dir = temporary(t);
  const presets = await api.mcpCommand(dir, ["presets"]);
  assert.ok(presets.length > 0);
  assert.ok(presets.every((preset) => preset.transport === "http"));
  assert.ok(!presets.some((preset) => preset.id === "imcp"));
  await assert.rejects(api.mcpCommand(dir, ["preset", "imcp"]), /in Aiden Agent/);
  const record = {
    id: "preset-imcp",
    name: "iMCP",
    presetId: "imcp",
    enabled: true,
    transport: "stdio",
    command: "/Applications/iMCP.app/Contents/MacOS/imcp-server",
  };
  const file = join(dir, "import.json");
  writeFileSync(file, JSON.stringify(record));
  await assert.rejects(
    api.mcpCommand(dir, ["add", file]),
    /Aiden Agent on your Mac|works only on a Mac/,
  );
  assert.deepEqual(await api.mcpCommand(dir, ["list"]), []);
  // A previous CLI could persist the raw preset. It stays removable and cannot be connected.
  writeFileSync(join(dir, "aiden-mcp.json"), JSON.stringify([record]));
  const pool = api.createCliMcpPool(dir);
  try {
    assert.deepEqual(await pool.listServers(), []);
    await assert.rejects(pool.connection(record), /disabled/);
  } finally {
    await pool.close();
  }
  assert.deepEqual(await api.mcpCommand(dir, ["remove", record.id]), { removed: record.id });
});

test("provider import rejects invalid configuration without replacing the previous file", async (t) => {
  const dir = temporary(t),
    original = { providers: {} };
  api.atomicJson(join(dir, "models.json"), original);
  await assert.rejects(api.importProviders(dir, { providers: { broken: { models: "invalid" } } }));
  assert.deepEqual(JSON.parse(readFileSync(join(dir, "models.json"), "utf8")), original);
});

test("CLI speech uses an isolated worker and rejects uninstalled models without downloading", async (t) => {
  const dir = temporary(t),
    original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const runtime = api.createCliSpeech(dir);
  try {
    const status = await runtime.service.status();
    assert.equal(typeof status.engine.ready, "boolean");
    assert.equal(status.input.maximumSeconds, 60);
    assert.ok(status.models.every((model) => !model.installed));
    await assert.rejects(runtime.service.select({ modelId: "parakeet-v3" }), /Download/);
    await assert.rejects(
      runtime.service.transcribe({
        encoding: "pcm_s16le",
        sampleRate: 16000,
        channels: 1,
        modelId: "parakeet-v3",
        pcmBase64: "AAA=",
      }),
      /not installed/,
    );
    assert.deepEqual(runtime.models.localModelDownloadStates(), []);
  } finally {
    await runtime.stop();
  }
});

test("daemon chat generation persists context and denies revoked workspace authority", async (t) => {
  const dir = temporary(t),
    requests = [];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "Remembered" }, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage: { prompt_tokens: 10, completion_tokens: 4, total_tokens: 14 } })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const workspace = await api.workspaceCommand(dir, ["add", dir]);
  await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
  const daemon = api.createDaemonChats(dir);
  await daemon.chatStore.create({
    id: "daemon-test",
    title: "Daemon chat",
    workspaceId: workspace.id,
  });
  const events = [];
  const owner = {
    id: 0,
    documentId: "test",
    isDestroyed: () => false,
    onInvalidated: () => () => {},
    send: (channel, value) => events.push({ channel, value }),
  };
  async function turn(content) {
    const admission = daemon.llmClient.beginChatTurn("daemon-test", "stream", "test");
    assert.ok(admission);
    assert.equal(daemon.llmClient.beginChatTurn("daemon-test", "other", "test"), null);
    try {
      await daemon.chatStore.appendMessage("daemon-test", { role: "user", content });
      admission.settleAsyncWork();
      await daemon.llmClient.start(
        "stream",
        {
          chatId: "daemon-test",
          workspaceId: workspace.id,
          providerId: "cli-test",
          model: "test",
          messages: [{ role: "user", content }],
        },
        owner,
        { usageSource: "scheduled" },
      );
      await daemon.llmClient.waitForChatIdle("daemon-test");
    } finally {
      admission.release();
    }
  }
  await turn("Remember the word apricot");
  await turn("What word?");
  assert.equal(
    events.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(events),
  );
  assert.equal(requests.length, 2);
  const loadTools = requests[0].tools.find((tool) => tool.function.name === "load_tools");
  assert.ok(loadTools, "daemon chats declare load_tools for on-demand extensions");
  assert.match(loadTools.function.description, /\btodo\b/u);
  assert.match(loadTools.function.description, /\brecall_memory\b/u);
  assert.ok(!requests[0].tools.some((tool) => tool.function.name === "todo"));
  assert.ok(!requests[0].tools.some((tool) => tool.function.name === "recall_memory"));
  assert.ok(JSON.stringify(requests[1].messages).includes("apricot"));
  assert.equal((await daemon.chatStore.get("daemon-test")).messages.length, 4);
  await api.workspaceCommand(dir, ["access", workspace.id, "none"]);
  await turn("Must be denied");
  assert.equal(requests.length, 2);
  assert.equal(events.at(-1).channel, "chat:error");
  await daemon.stop();
  assert.deepEqual(daemon.activity.snapshot().activeChatIds, []);
});

test("a daemon turn that fails before its session opens still stops the MCP servers it started", async (t) => {
  const dir = temporary(t);
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: "http://127.0.0.1:9/v1",
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  api.atomicJson(join(dir, "aiden-mcp.json"), [fixtureServer(dir, "turn")]);
  const workspace = await api.workspaceCommand(dir, ["add", dir]);
  await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
  const daemon = api.createDaemonChats(dir);
  t.after(() => daemon.stop());
  // A leaked server would keep the test runner alive; reap it so a regression fails instead of hanging.
  t.after(() => {
    for (const pid of existsSync(join(dir, "turn.pid"))
      ? readFileSync(join(dir, "turn.pid"), "utf8").trim().split("\n").map(Number)
      : []) {
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        /* already exited */
      }
    }
  });
  await daemon.chatStore.create({
    id: "early-failure",
    title: "Early failure",
    workspaceId: workspace.id,
  });
  // An unreadable session journal fails the turn after the extensions connected MCP.
  mkdirSync(daemon.sessionPath("early-failure"), { recursive: true });
  const events = [];
  const owner = {
    id: 0,
    documentId: "test",
    isDestroyed: () => false,
    onInvalidated: () => () => {},
    send: (channel, value) => events.push({ channel, value }),
  };
  const admission = daemon.llmClient.beginChatTurn("early-failure", "stream", "test");
  assert.ok(admission);
  try {
    await daemon.chatStore.appendMessage("early-failure", { role: "user", content: "Hello" });
    admission.settleAsyncWork();
    assert.equal(
      await daemon.llmClient.start(
        "stream",
        {
          chatId: "early-failure",
          workspaceId: workspace.id,
          providerId: "cli-test",
          model: "test",
          messages: [{ role: "user", content: "Hello" }],
        },
        owner,
        { usageSource: "scheduled" },
      ),
      true,
    );
    await daemon.llmClient.waitForChatIdle("early-failure");
  } finally {
    admission.release();
  }
  assert.equal(events.at(-1).channel, "chat:error");
  assert.match(events.at(-1).value.message, /EISDIR/);
  const pids = readFileSync(join(dir, "turn.pid"), "utf8").trim().split("\n").map(Number);
  assert.equal(pids.length, 1);
  assert.throws(() => process.kill(pids[0], 0), /ESRCH/, "the turn's stdio MCP server exited");
});

test("built CLI creates and safely removes its own managed worktree", (t) => {
  const dir = temporary(t),
    repo = join(dir, "repo"),
    agentDir = join(dir, "agent");
  function git(args) {
    const result = spawnSync("git", args, { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
  }
  git(["init", repo]);
  git([
    "-C",
    repo,
    "-c",
    "user.name=Aiden Test",
    "-c",
    "user.email=aiden-test@example.invalid",
    "commit",
    "--allow-empty",
    "-m",
    "Initial",
  ]);
  function cli(args) {
    const result = spawnSync(process.execPath, [join(pkg, "dist/app/cli.js"), ...args], {
      cwd: repo,
      env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" },
      encoding: "utf8",
      timeout: 30000,
    });
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  }
  const created = cli(["worktree", "create", "feature/cli-parity-test"]);
  assert.ok(statSync(created.path).isDirectory());
  assert.equal(cli(["worktree", "list"]).length, 1);
  assert.equal(cli(["worktree", "remove", created.path]).removed, created.path);
  assert.deepEqual(cli(["worktree", "list"]), []);
});

test("source-attributed usage is stored in the desktop ledger format", async (t) => {
  const dir = temporary(t);
  const message = {
    role: "assistant",
    provider: "test",
    model: "test",
    timestamp: Date.now(),
    stopReason: "stop",
    content: [],
    usage: {
      input: 10,
      output: 5,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 15,
      cost: { input: 0.1, output: 0.2, cacheRead: 0, cacheWrite: 0, total: 0.3 },
    },
  };
  await Promise.all([
    api.recordUsage(dir, "chat", message),
    api.recordUsage(dir, "advisor", message),
  ]);
  const raw = JSON.parse(readFileSync(join(dir, "usage.json"), "utf8"));
  assert.equal(raw.version, 1);
  assert.deepEqual(raw.buckets.map((bucket) => bucket.source).sort(), ["advisor", "chat"]);
  assert.equal(
    raw.buckets.reduce((total, bucket) => total + bucket.tokens.total, 0),
    30,
  );
});

test("a turn's usage recorded as one batch leaves the same ledger as recording each message, and skips a message it cannot read", async (t) => {
  const batched = temporary(t),
    single = temporary(t);
  const cost = (total) => ({ input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total });
  const message = (overrides) => ({
    role: "assistant",
    provider: "test",
    model: "one",
    timestamp: Date.UTC(2026, 10, 2, 12),
    stopReason: "stop",
    content: [],
    usage: { input: 10, output: 5, cacheRead: 2, cacheWrite: 0, totalTokens: 17, cost: cost(0.3) },
    ...overrides,
  });
  const turn = [
    message({}),
    message({ model: "two", stopReason: "toolUse" }),
    null,
    message({
      stopReason: "aborted",
      usage: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0, cost: cost(0) },
    }),
    message({ provider: "ollama", model: "local", stopReason: "error" }),
    message({ stopReason: "length", timestamp: Date.UTC(2026, 10, 3, 12), usage: undefined }),
    message({}),
  ];
  // Both ledgers already hold an advisor attempt, which the batch keeps.
  for (const dir of [batched, single])
    await api.recordUsageRecord(
      dir,
      {
        timestamp: Date.UTC(2026, 10, 1, 12),
        source: "advisor",
        providerId: "p",
        providerLabel: "p",
        modelId: "m",
        modelLabel: "m",
        local: false,
        status: "failed",
        tokens: null,
        costStatus: "unavailable",
      },
      "attempt",
    );
  await api.recordUsages(batched, "chat", turn);
  for (const entry of turn) await api.recordUsage(single, "chat", entry).catch(() => {});
  const ledger = (dir) => JSON.parse(readFileSync(join(dir, "usage.json"), "utf8"));
  assert.deepEqual(ledger(batched), ledger(single));
  assert.equal(
    (await api.usageSummary(batched)).totals.requests,
    7,
    "six readable messages plus the earlier attempt",
  );
  assert.equal(ledger(batched).accountedAttempts.length, 1);
  // An empty turn writes nothing.
  const empty = temporary(t);
  await api.recordUsages(empty, "chat", []);
  assert.equal(existsSync(join(empty, "usage.json")), false);
});

test("a turn's usage batch survives a transient ledger failure without losing or doubling records", async (t) => {
  const nodeFsPromises = createRequire(import.meta.url)("node:fs/promises");
  const { readFile: originalRead, open: originalOpen, rm: originalRemove } = nodeFsPromises;
  t.after(() => {
    nodeFsPromises.readFile = originalRead;
    nodeFsPromises.open = originalOpen;
    nodeFsPromises.rm = originalRemove;
    syncBuiltinESMExports();
  });
  const message = (model) => ({
    role: "assistant",
    provider: "test",
    model,
    timestamp: Date.UTC(2026, 10, 2, 12),
    stopReason: "stop",
    content: [],
    usage: {
      input: 10,
      output: 5,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 15,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0.3 },
    },
  });
  const turn = [message("one"), message("two"), message("three")];
  const expected = temporary(t);
  await api.recordUsages(expected, "chat", turn);
  const ledger = (dir) => JSON.parse(readFileSync(join(dir, "usage.json"), "utf8"));

  // The batch's read fails once; every message is still recorded.
  const readFails = temporary(t);
  let reads = 0;
  nodeFsPromises.readFile = async (path, ...rest) => {
    if (String(path) === join(readFails, "usage.json") && ++reads === 1)
      throw Object.assign(new Error("I/O error"), { code: "EIO" });
    return originalRead(path, ...rest);
  };
  syncBuiltinESMExports();
  await api.recordUsages(readFails, "chat", turn);
  nodeFsPromises.readFile = originalRead;
  syncBuiltinESMExports();
  assert.equal(reads > 1, true, "the records were retried after the failed read");
  assert.deepEqual(ledger(readFails), ledger(expected));

  // The write fails after its rename (the directory fsync); the turn is not counted twice.
  const syncFails = temporary(t);
  let syncs = 0;
  nodeFsPromises.open = async (path, flags, ...rest) => {
    if (String(path) === syncFails && flags === "r" && ++syncs === 1)
      throw Object.assign(new Error("I/O error"), { code: "EIO" });
    return originalOpen(path, flags, ...rest);
  };
  syncBuiltinESMExports();
  await api.recordUsages(syncFails, "chat", turn);
  nodeFsPromises.open = originalOpen;
  syncBuiltinESMExports();
  assert.equal(syncs, 1);
  assert.deepEqual(ledger(syncFails), ledger(expected));
  assert.equal((await api.usageSummary(syncFails)).totals.requests, 3);

  // The directory fsync fails and so does the read that would confirm the
  // rename; the write may have landed, so the records are not retried.
  const unverifiable = temporary(t);
  let unverifiableSyncs = 0,
    unverifiableReads = 0;
  nodeFsPromises.open = async (path, flags, ...rest) => {
    if (String(path) === unverifiable && flags === "r" && ++unverifiableSyncs === 1)
      throw Object.assign(new Error("I/O error"), { code: "EIO" });
    return originalOpen(path, flags, ...rest);
  };
  nodeFsPromises.readFile = async (path, ...rest) => {
    if (String(path) === join(unverifiable, "usage.json") && ++unverifiableReads === 2)
      throw Object.assign(new Error("I/O error"), { code: "EIO" });
    return originalRead(path, ...rest);
  };
  syncBuiltinESMExports();
  await api.recordUsages(unverifiable, "chat", turn);
  nodeFsPromises.open = originalOpen;
  nodeFsPromises.readFile = originalRead;
  syncBuiltinESMExports();
  assert.equal(unverifiableReads, 2, "no record was retried after the unverifiable write");
  assert.deepEqual(ledger(unverifiable), ledger(expected));
  assert.equal((await api.usageSummary(unverifiable)).totals.requests, 3);

  // Releasing the lease fails after a successful write; the turn is not counted twice.
  const releaseFails = temporary(t);
  let removals = 0;
  nodeFsPromises.rm = async (target, ...rest) => {
    const result = await originalRemove(target, ...rest);
    if (String(target) === join(releaseFails, "usage-writer.lock") && ++removals === 1)
      throw Object.assign(new Error("I/O error"), { code: "EIO" });
    return result;
  };
  syncBuiltinESMExports();
  try {
    await api.recordUsages(releaseFails, "chat", turn);
  } finally {
    nodeFsPromises.rm = originalRemove;
    syncBuiltinESMExports();
  }
  assert.equal(removals, 1, "no record was retried after the batch was written");
  assert.deepEqual(ledger(releaseFails), ledger(expected));
  assert.equal((await api.usageSummary(releaseFails)).totals.requests, 3);
});

test("portable chat import persists user-only conversations and never changes its source", async (t) => {
  const dir = temporary(t),
    source = join(dir, "source.aiden-chat.json");
  api.atomicJson(source, {
    schema: "aiden.chat.export",
    version: 1,
    chat: {
      title: "Imported chat",
      messages: [{ id: "one", role: "user", content: "Hello", createdAt: 100 }],
    },
  });
  const before = readFileSync(source);
  const result = await api.importSession(join(dir, "agent"), dir, source);
  assert.equal(result.messages, 1);
  assert.notEqual(result.path, source);
  const imported = api.SessionManager.open(result.path);
  assert.equal(imported.getSessionName(), "Imported chat");
  assert.equal(api.messageText(imported.buildSessionContext().messages[0].content), "Hello");
  assert.deepEqual(readFileSync(source), before);
});

test("portable chat import keeps assistant attachments through a CLI export round trip", async (t) => {
  const dir = temporary(t),
    source = join(dir, "source.aiden-chat.json"),
    target = join(dir, "again.aiden-chat.json");
  const data =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
  const image = {
    id: "generated-dot",
    kind: "image",
    name: "Generated image.png",
    mimeType: "image/png",
    size: Buffer.from(data, "base64").length,
    data,
  };
  api.atomicJson(source, {
    schema: "aiden.chat.export",
    version: 1,
    chat: {
      title: "Images",
      messages: [
        { id: "one", role: "user", content: "Draw a dot", createdAt: 100 },
        {
          id: "two",
          role: "assistant",
          content: "Here it is",
          createdAt: 200,
          attachments: [image],
        },
        { id: "three", role: "user", content: "Thanks", createdAt: 300 },
      ],
    },
  });
  const result = await api.importSession(join(dir, "agent"), dir, source);
  assert.equal(result.messages, 3);
  const imported = api.SessionManager.open(result.path);
  assert.deepEqual(
    imported
      .buildSessionContext()
      .messages.map((message) => [message.role, api.messageText(message.content)]),
    [
      ["user", "Draw a dot"],
      ["assistant", "Here it is"],
      ["user", "Thanks"],
    ],
  );
  await api.exportSession(imported, target);
  const messages = JSON.parse(readFileSync(target, "utf8")).chat.messages;
  assert.deepEqual(
    messages.map((message) => [message.role, message.content]),
    [
      ["user", "Draw a dot"],
      ["assistant", "Here it is"],
      ["user", "Thanks"],
    ],
  );
  assert.deepEqual(messages[1].attachments, [image]);

  // Re-importing the CLI journal keeps the assistant's attachment, still outside model context.
  const journalBefore = readFileSync(result.path);
  const again = await api.importSession(join(dir, "agent"), dir, result.path);
  assert.deepEqual(readFileSync(result.path), journalBefore, "the source journal is unchanged");
  const reimported = api.SessionManager.open(again.path);
  assert.equal(
    reimported
      .buildSessionContext()
      .messages.some(
        (message) =>
          Array.isArray(message.content) && message.content.some((part) => part.type === "image"),
      ),
    false,
  );
  const second = join(dir, "second.aiden-chat.json");
  await api.exportSession(reimported, second);
  assert.deepEqual(JSON.parse(readFileSync(second, "utf8")).chat.messages[1].attachments, [image]);

  // Branching at the assistant keeps its attachment; the abandoned continuation is gone.
  const assistantEntry = imported
    .getBranch()
    .find((entry) => entry.type === "message" && entry.message.role === "assistant");
  imported.branch(assistantEntry.id);
  imported.appendMessage({ role: "user", content: "Make it bigger", timestamp: 400 });
  const branched = join(dir, "branched.aiden-chat.json");
  await api.exportSession(imported, branched);
  const branchedMessages = JSON.parse(readFileSync(branched, "utf8")).chat.messages;
  assert.deepEqual(
    branchedMessages.map((message) => message.content),
    ["Draw a dot", "Here it is", "Make it bigger"],
  );
  assert.deepEqual(branchedMessages[1].attachments, [image]);
});

test("desktop v4 import reads through the repository port into an independent CLI journal", async (t) => {
  const dir = temporary(t),
    repository = api.createCurrentPiSessionRepository(join(dir, "desktop"));
  const session = await repository.create({
    id: "desktop-chat",
    cwd: dir,
    metadata: { title: "Desktop chat" },
  });
  await session.appendMessage({ role: "user", content: "From desktop", timestamp: Date.now() });
  // A design chat journals its canvas status note; it is private model context, not a conversation message.
  await session.appendMessage({
    role: "system",
    content: "",
    sections: { "design-canvas-status": "Design canvas right now: The canvas has 1 frame." },
    timestamp: Date.now(),
  });
  const metadata = await session.getMetadata(),
    before = readFileSync(metadata.path);
  const imported = await api.importSession(join(dir, "agent"), dir, metadata.path);
  assert.equal(imported.messages, 1);
  assert.equal(api.SessionManager.open(imported.path).getSessionName(), "Desktop chat");
  assert.deepEqual(readFileSync(metadata.path), before);
});

test("Remote HTTPS serves private workspaces, persists turns once, replays SSE and revokes devices", async (t) => {
  const dir = temporary(t),
    requests = [];
  const provider = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "Remote succeeded" }, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage: { prompt_tokens: 10, completion_tokens: 4, total_tokens: 14 } })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => provider.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    provider.closeAllConnections();
    provider.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${provider.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text", "image"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const workspace = await api.workspaceCommand(dir, ["add", dir]);
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const daemon = api.createDaemonChats(dir),
    scheduler = api.createCliScheduler(dir);
  const generationEvents = [];
  const start = daemon.llmClient.start;
  daemon.llmClient.start = (id, params, owner, options) =>
    start(
      id,
      params,
      {
        ...owner,
        send: (channel, payload) => {
          generationEvents.push({ channel, payload });
          owner.send(channel, payload);
        },
      },
      options,
    );
  const remote = await api.createCliRemote(dir, daemon, scheduler, {
    discovery: { async start() {}, stop() {} },
  });
  t.after(async () => {
    await remote.stop();
    await scheduler.service.stopAndSettle();
  });
  await remote.start();
  const status = await remote.service.status();
  assert.equal(status.running, true);
  const issued = await remote.state.issueDevice({
    name: "Test phone",
    type: "iphone",
    clientVersion: "test",
  });
  const ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
  async function request(path, method = "GET", body, key, headers = {}) {
    return new Promise((resolve, reject) => {
      const request = httpsRequest(
        {
          hostname: "127.0.0.1",
          port: status.lanPort,
          ca,
          path: `/api/aiden/v1${path}`,
          method,
          headers: {
            authorization: `Bearer ${issued.credential}`,
            "aiden-protocol-version": "1",
            ...(body ? { "content-type": "application/json" } : {}),
            ...(key ? { "idempotency-key": key } : {}),
            ...headers,
          },
        },
        (response) => {
          let data = "";
          response.on("data", (chunk) => {
            data += chunk;
          });
          response.on("end", () =>
            resolve({
              status: response.statusCode,
              data: response.headers["content-type"]?.includes("json") ? JSON.parse(data) : data,
            }),
          );
        },
      );
      request.setTimeout(15000, () =>
        request.destroy(new Error(`Remote request timed out: ${method} ${path}`)),
      );
      request.on("error", reject);
      request.end(body ? JSON.stringify(body) : undefined);
    });
  }
  const workspaces = await request("/workspaces");
  assert.equal(workspaces.status, 200, JSON.stringify(workspaces));
  assert.ok(!JSON.stringify(workspaces.data).includes(dir));
  const created = await request(
    "/chats",
    "POST",
    { workspaceId: workspace.id, providerId: "cli-test", modelId: "test" },
    "create-cli-test-0001",
  );
  assert.equal(created.status, 201, JSON.stringify(created));
  const path = `/chats/${created.data.id}/turns`;
  // The photo is kept as its own file beside the chat; the model still receives it.
  const photo =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
  const uploaded = await request(`/chats/${created.data.id}/attachments`, "POST", {
    name: "photo.png",
    mimeType: "image/png",
    kind: "image",
    data: photo,
  });
  assert.equal(uploaded.status, 201, JSON.stringify(uploaded));
  const turn = await request(
    path,
    "POST",
    { text: "Hello remote", attachmentIds: [uploaded.data.id] },
    "turn-cli-test-000001",
  );
  assert.equal(turn.status, 202, JSON.stringify(turn));
  await daemon.llmClient.waitForChatIdle(created.data.id);
  // The photo reaches pi as an image (pi may replace it with its own "omitted" note when it can't resize it).
  const carriesPhoto = (body) =>
    /image\/png;base64|\[Image omitted/u.test(
      JSON.stringify(body.messages.filter((message) => message.role === "user")),
    );
  assert.ok(carriesPhoto(requests[0]), JSON.stringify(generationEvents));
  assert.ok(
    !readFileSync(join(dir, "daemon-chats", `${created.data.id}.json`), "utf8").includes(photo),
  );
  const repeated = await request(
    path,
    "POST",
    { text: "Hello remote", attachmentIds: [uploaded.data.id] },
    "turn-cli-test-000001",
  );
  assert.deepEqual(repeated, turn);
  assert.equal(requests.length, 1, JSON.stringify(generationEvents));
  const chat = await request(`/chats/${created.data.id}`);
  assert.equal(chat.data.messages.at(-1).text, "Remote succeeded");
  const events = await request(`/streams/${turn.data.streamId}/events`);
  assert.equal(events.status, 200);
  assert.match(events.data, /event: done/);
  assert.match(events.data, /event: timeline/);
  assert.match(events.data, /Remote succeeded/);
  // The finished stream reaches the daemon's journal, so a restarted daemon can still replay it.
  let journaled;
  for (let attempt = 0; attempt < 50 && !journaled; attempt += 1) {
    const archive = existsSync(join(dir, "remote-streams.json"))
      ? JSON.parse(readFileSync(join(dir, "remote-streams.json"), "utf8"))
      : { streams: [] };
    journaled = archive.streams.find((stream) => stream.streamId === turn.data.streamId);
    if (!journaled) await new Promise((resolve) => setTimeout(resolve, 100));
  }
  assert.equal(journaled?.state, "done");
  assert.equal(journaled.events.at(-1).type, "done");
  // The daemon forks without summaries, and the fork's next turn carries the copied history to the model.
  const features = (await request("/server")).data.features;
  assert.ok(features.includes("chat-fork-v1"));
  assert.ok(!features.includes("chat-fork-summary-v1"));
  assert.ok(!features.includes("bot-durable-session-v1"));
  assert.ok(!features.includes("bot-memory-v1"));
  assert.ok(!features.includes("bot-proactive-v1"));
  // The opt-in host descriptor names this server's platform, as a desktop's does.
  const descriptor = await request("/health?detail=host");
  assert.equal(descriptor.status, 200, JSON.stringify(descriptor));
  assert.equal(descriptor.data.platform, { darwin: "mac", linux: "linux" }[process.platform]);
  // The server has no skill registry, so it neither advertises skills nor grants them.
  assert.ok(!features.includes("chat-skills-v1"));
  // A progress-aware device paired here holds only what `/server` offers it.
  const { bootstrap, sessionId: pairingSession } = await remote.service.beginPairing("lan");
  const paired = await request("/pairing/exchange", "POST", {
    secret: bootstrap.secret,
    deviceName: "Progress phone",
    deviceType: "iphone",
    clientVersion: "test",
    acceptsBotCapabilities: true,
    acceptsProgressCapabilities: true,
  });
  assert.equal(paired.status, 200, JSON.stringify(paired));
  // `aiden remote pair-status` reports the finished pairing, not a window still finishing.
  assert.deepEqual(await remote.command(["pair-status"]), {
    sessionId: pairingSession,
    state: "paired",
    deviceId: paired.data.deviceId,
  });
  const pairedServer = (
    await request("/server", "GET", undefined, undefined, {
      authorization: `Bearer ${paired.data.credential}`,
    })
  ).data;
  assert.deepEqual(
    paired.data.capabilities.filter(
      (capability) => !pairedServer.serverCapabilities.includes(capability),
    ),
    [],
  );
  assert.ok(!paired.data.capabilities.includes("skills:invoke"));
  const forked = await request(
    `/chats/${created.data.id}/fork`,
    "POST",
    { messageId: chat.data.messages.at(-1).id, position: "after" },
    "fork-cli-test-000001",
    { "if-match": chat.data.revision },
  );
  assert.equal(forked.status, 201, JSON.stringify(forked));
  assert.equal(forked.data.chat.forkedFrom.chatId, created.data.id);
  assert.deepEqual(
    forked.data.chat.messages.map((message) => message.text),
    ["Hello remote", "Remote succeeded"],
  );
  const followUp = await request(
    `/chats/${forked.data.chat.id}/turns`,
    "POST",
    { text: "Continue in the fork" },
    "turn-cli-fork-000001",
  );
  assert.equal(followUp.status, 202, JSON.stringify(followUp));
  await daemon.llmClient.waitForChatIdle(forked.data.chat.id);
  assert.equal(requests.length, 2, JSON.stringify(generationEvents));
  // The fork's journal is seeded from the copied history, photo included.
  assert.ok(carriesPhoto(requests[1]));
  assert.deepEqual(
    requests[1].messages
      .filter((message) => message.role !== "system")
      .map((message) => [message.role, JSON.stringify(message.content)])
      .map(([role, content]) => [
        role,
        ["Hello remote", "Remote succeeded", "Continue in the fork"].find((text) =>
          content.includes(text),
        ),
      ]),
    [
      ["user", "Hello remote"],
      ["assistant", "Remote succeeded"],
      ["user", "Continue in the fork"],
    ],
  );
  assert.equal((await request(`/chats/${created.data.id}`)).data.messages.length, 2);
  assert.equal((await remote.command(["revoke", issued.device.id])).revoked, true);
  assert.equal((await request("/workspaces")).status, 403);
});

test("Remote starts and keeps persisting after loading a stream journal this build cannot read", async (t) => {
  const dir = temporary(t),
    journal = join(dir, "remote-streams.json");
  // Well-formed JSON from a build whose event vocabulary this one rejects.
  const unreadable = JSON.stringify({
    version: 1,
    streams: [
      {
        streamId: "old",
        chatId: "chat-old",
        turnId: "turn-old",
        deviceId: "device-old",
        state: "done",
        updatedAt: 1,
        events: [
          {
            protocolVersion: 1,
            streamId: "old",
            sequence: 1,
            timestamp: "2026-01-01T00:00:00.000Z",
            type: "finished_v2",
            terminal: true,
            payload: {},
          },
        ],
      },
    ],
  });
  writeFileSync(journal, unreadable);
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const daemon = api.createDaemonChats(dir),
    scheduler = api.createCliScheduler(dir);
  const remote = await api.createCliRemote(dir, daemon, scheduler, {
    discovery: { async start() {}, stop() {} },
  });
  t.after(async () => {
    await remote.stop();
    await scheduler.service.stopAndSettle();
  });
  await remote.start();
  assert.equal((await remote.service.status()).running, true);
  const issued = await remote.state.issueDevice({
    name: "Test phone",
    type: "iphone",
    clientVersion: "test",
  });
  assert.equal((await remote.command(["revoke", issued.device.id])).revoked, true);
  const rescues = readdirSync(dir).filter((name) =>
    name.startsWith("remote-streams.json.invalid-"),
  );
  assert.equal(rescues.length, 1);
  assert.equal(readFileSync(join(dir, rescues[0]), "utf8"), unreadable);
  assert.deepEqual(JSON.parse(readFileSync(journal, "utf8")).streams, []);
});

test("Bots retain one-shot notice, exact Custom tools, revocation and independent rollback anchors", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir),
    requests = [];
  const originalEntry = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (originalEntry === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = originalEntry;
  });
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    requests.push(parsed);
    const first = !parsed.messages.some((message) => message.role === "tool");
    const delta = first
      ? {
          role: "assistant",
          tool_calls: [
            {
              index: 0,
              id: "bot-write",
              type: "function",
              function: {
                name: "write_file",
                arguments: JSON.stringify({ path: "generated.txt", content: "Bot-owned write" }),
              },
            },
          ],
        }
      : { role: "assistant", content: "Bot finished" };
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "bot", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "bot", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: first ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliBots(dir, daemon);
  daemon.setBots(runtime);
  t.after(async () => {
    await runtime.stop();
    await daemon.stop();
  });
  const audienceId = "cli:local",
    app = runtime.application;
  const notice = await app.noticeStatus(audienceId);
  assert.equal(notice.requiresAcknowledgement, true);
  assert.equal((await app.capabilityCatalog(audienceId)).notice.requiresAcknowledgement, true);
  await app.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await app.capabilityCatalog(audienceId);
  const provider = catalog.providers.find((item) => item.label === "cli-test");
  assert.ok(provider, JSON.stringify(catalog.providers));
  const custom = {
    providerId: provider.id,
    modelId: provider.models[0].id,
    fileScopeIds: catalog.fileScopes
      .filter((item) => item.kind === "bot_home")
      .map((item) => item.id),
    shellEnabled: false,
    connectionIds: [],
    skillIds: [],
    otherCapabilityIds: [],
  };
  const bot = await app.createBot({
    audienceId,
    bot: {
      name: "Scoped helper",
      instructions: "Help in the Bot folder",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: { accessMode: "custom", catalogRevision: catalog.revision, custom },
  });
  const chat = await app.createChat({
    audienceId,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const lease = await runtime.authority.admit({ audienceId, botId: bot.id, chatId: chat.id });
  const tools = await runtime.tools(lease);
  assert.ok(tools.some((tool) => tool.name === "read_file"));
  assert.ok(!tools.some((tool) => tool.name === "run_command"));
  const write = tools.find((tool) => tool.name === "write_file");
  const result = await write.execute("one", { path: "note.txt", content: "Scoped" });
  assert.ok(!result.isError);
  assert.equal(readFileSync(join(lease.authority.workingDirectory, "note.txt"), "utf8"), "Scoped");
  const decoyDirectory = join(dir, "build", "native"),
    decoyMarker = join(dir, "decoy-ran");
  mkdirSync(decoyDirectory, { recursive: true });
  const decoy = join(decoyDirectory, "aiden-subagent-file-mutator");
  writeFileSync(decoy, `#!/bin/sh\ntouch '${decoyMarker}'\nexit 1\n`);
  chmodSync(decoy, 0o755);
  const originalCwd = process.cwd();
  process.chdir(dir);
  try {
    const edit = tools.find((tool) => tool.name === "edit_file");
    const edited = await edit.execute("edit-outside-repo", {
      path: "note.txt",
      old_string: "Scoped",
      new_string: "Edited",
    });
    assert.ok(!edited.isError);
  } finally {
    process.chdir(originalCwd);
  }
  assert.equal(readFileSync(join(lease.authority.workingDirectory, "note.txt"), "utf8"), "Edited");
  assert.equal(existsSync(decoyMarker), false);
  await assert.rejects(write.execute("escape", { path: "../escape.txt", content: "Denied" }));
  const turn = daemon.llmClient.beginChatTurn(chat.id, "bot-stream", "bot-owner");
  assert.ok(turn);
  const generationEvents = [];
  const owner = {
    id: 0,
    documentId: "bot-owner",
    isDestroyed: () => false,
    onInvalidated: () => () => {},
    send: (channel, value) => generationEvents.push({ channel, value }),
  };
  await daemon.chatStore.appendMessage(chat.id, { role: "user", content: "Write a file" });
  turn.settleAsyncWork();
  assert.equal(
    await daemon.llmClient.start(
      "bot-stream",
      {
        chatId: chat.id,
        providerId: "cli-test",
        model: "test",
        messages: [{ role: "user", content: "Write a file" }],
      },
      owner,
      { usageSource: "chat", botAudienceId: audienceId },
    ),
    true,
  );
  await daemon.llmClient.waitForChatIdle(chat.id);
  turn.release();
  assert.equal(
    generationEvents.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(generationEvents),
  );
  assert.equal(
    readFileSync(join(lease.authority.workingDirectory, "generated.txt"), "utf8"),
    "Bot-owned write",
  );
  assert.ok(JSON.stringify(requests[0].messages).includes("Help in the Bot folder"));
  assert.ok(
    !requests[0].tools.some((tool) =>
      ["bash", "run_command", "web_search", "subagent"].includes(tool.function.name),
    ),
  );
  // Updating the migrated Aiden configuration must invalidate live Bot leases.
  const invalidated = new Promise((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error("MCP update did not invalidate Bot authority")),
      2000,
    );
    lease.signal.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
  });
  api.atomicJson(join(dir, "aiden-mcp.json"), []);
  await invalidated;
  await assert.rejects(
    write.execute("mcp-revoked", { path: "mcp-revoked.txt", content: "Denied" }),
  );
  assert.equal(existsSync(join(lease.authority.workingDirectory, "mcp-revoked.txt")), false);
  await app.revokeNoticeAudience(audienceId);
  await assert.rejects(write.execute("revoked", { path: "revoked.txt", content: "Denied" }));
  lease.release();
  assert.equal(statSync(join(dir, "authority/bot-anchor.json")).mode & 0o777, 0o600);
  await runtime.stop();
  const resumed = await api.createCliBots(dir, daemon);
  try {
    assert.equal((await resumed.application.get(bot.id)).name, "Scoped helper");
    assert.equal(
      (await resumed.application.noticeStatus(audienceId)).requiresAcknowledgement,
      true,
    );
  } finally {
    await resumed.stop();
  }
});

test("a paired phone sends to a default-mode Bot chat only while the server owner's notice is acknowledged", async (t) => {
  const dir = temporary(t),
    requests = [];
  const provider = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "bot", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "Bot replied" }, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "bot", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => provider.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    provider.closeAllConnections();
    provider.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${provider.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const daemon = api.createDaemonChats(dir),
    scheduler = api.createCliScheduler(dir);
  const remote = await api.createCliRemote(dir, daemon, scheduler, {
    discovery: { async start() {}, stop() {} },
  });
  t.after(async () => {
    await remote.stop();
    await scheduler.service.stopAndSettle();
  });
  await remote.start();
  // The owner sets the Bot up on the server, as `aiden bots acknowledge|create|chat` do.
  const owner = "cli:local",
    app = remote.bots.application;
  const notice = await app.noticeStatus(owner);
  await app.acknowledgeNotice(owner, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await app.capabilityCatalog(owner);
  const model = catalog.providers.find((item) => item.label === "cli-test");
  assert.ok(model, JSON.stringify(catalog.providers));
  const custom = {
    providerId: model.id,
    modelId: model.models[0].id,
    fileScopeIds: [],
    shellEnabled: false,
    connectionIds: [],
    skillIds: [],
    otherCapabilityIds: [],
  };
  const bot = await app.createBot({
    audienceId: owner,
    bot: {
      name: "Ada",
      instructions: "Help briefly",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: { accessMode: "custom", catalogRevision: catalog.revision, custom },
  });
  const chat = await app.createChat({
    audienceId: owner,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const status = await remote.service.status();
  const issued = await remote.state.issueDevice({
    name: "Test phone",
    type: "iphone",
    clientVersion: "test",
    capabilities: ["server:read", "chat:read", "chat:write", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });
  const ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
  const request = (path, method = "GET", body, key) =>
    new Promise((resolve, reject) => {
      const sent = httpsRequest(
        {
          hostname: "127.0.0.1",
          port: status.lanPort,
          ca,
          path: `/api/aiden/v1${path}`,
          method,
          headers: {
            authorization: `Bearer ${issued.credential}`,
            "aiden-protocol-version": "1",
            ...(body ? { "content-type": "application/json" } : {}),
            ...(key ? { "idempotency-key": key } : {}),
          },
        },
        (response) => {
          let data = "";
          response.on("data", (chunk) => {
            data += chunk;
          });
          response.on("end", () =>
            resolve({
              status: response.statusCode,
              data: response.headers["content-type"]?.includes("json") ? JSON.parse(data) : data,
            }),
          );
        },
      );
      sent.setTimeout(15000, () =>
        sent.destroy(new Error(`Remote request timed out: ${method} ${path}`)),
      );
      sent.on("error", reject);
      sent.end(body ? JSON.stringify(body) : undefined);
    });
  const path = `/chats/${chat.id}/turns`;
  assert.equal((await request(`/chats/${chat.id}`)).status, 200);
  const turn = await request(path, "POST", { text: "Hello Ada" }, "bot-turn-from-phone-01");
  assert.equal(turn.status, 202, JSON.stringify(turn));
  await daemon.llmClient.waitForChatIdle(chat.id);
  assert.equal(requests.length, 1);
  assert.ok(JSON.stringify(requests[0].messages).includes("Help briefly"));
  assert.equal((await request(`/chats/${chat.id}`)).data.messages.at(-1).text, "Bot replied");
  // Withdrawing the owner's notice decision refuses the phone too, before anything runs.
  await app.revokeNoticeAudience(owner);
  const refused = await request(path, "POST", { text: "Still there?" }, "bot-turn-from-phone-02");
  assert.equal(refused.status, 404, JSON.stringify(refused));
  assert.equal(requests.length, 1);
  // On the server, the same refusal says the notice is what is missing and how to accept it.
  await assert.rejects(
    remote.bots.preflight({
      audienceId: owner,
      botId: bot.id,
      chatId: chat.id,
      providerId: "cli-test",
      model: "test",
    }),
    (error) =>
      error.classification === "access_unavailable" &&
      /access notice/u.test(error.message) &&
      error.message.includes("aiden bots acknowledge"),
  );
  // Acknowledged again on the host, the phone's turns run once more.
  await app.acknowledgeNotice(owner, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const resumed = await request(path, "POST", { text: "Still there?" }, "bot-turn-from-phone-03");
  assert.equal(resumed.status, 202, JSON.stringify(resumed));
  await daemon.llmClient.waitForChatIdle(chat.id);
  assert.equal(requests.length, 2);
  // Let the finished stream reach the journal before the data directory goes.
  for (let attempt = 0; attempt < 50; attempt += 1) {
    const archive = existsSync(join(dir, "remote-streams.json"))
      ? JSON.parse(readFileSync(join(dir, "remote-streams.json"), "utf8"))
      : { streams: [] };
    if (
      archive.streams.some(
        (stream) => stream.streamId === resumed.data.streamId && stream.state === "done",
      )
    )
      break;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
});

test("once durable Bot sessions are switched on, a paired device's old Bot chat is history only", async (t) => {
  const dir = temporary(t);
  // The provider is never reached: every write below is refused before a turn starts.
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: "http://127.0.0.1:9/v1",
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const daemon = api.createDaemonChats(dir),
    scheduler = api.createCliScheduler(dir);
  const runtime = await api.createCliBots(dir, daemon);
  const remote = await api.createCliRemote(dir, daemon, scheduler, {
    bots: runtime,
    discovery: { async start() {}, stop() {} },
  });
  t.after(async () => {
    await remote.stop();
    await scheduler.service.stopAndSettle();
    await runtime.stop();
  });
  await remote.start();
  const owner = "cli:local",
    app = runtime.application;
  const notice = await app.noticeStatus(owner);
  await app.acknowledgeNotice(owner, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await app.capabilityCatalog(owner);
  const model = catalog.providers.find((item) => item.label === "cli-test");
  assert.ok(model);
  const bot = await app.createBot({
    audienceId: owner,
    bot: {
      name: "Ada",
      instructions: "Help briefly",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: model.id,
        modelId: model.models[0].id,
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  const chat = await app.createChat({
    audienceId: owner,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const status = await remote.service.status();
  const issued = await remote.state.issueDevice({
    name: "Test phone",
    type: "iphone",
    clientVersion: "test",
    capabilities: ["server:read", "chat:read", "chat:write", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });
  const ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
  const request = (path, method = "GET", body, headers = {}) =>
    new Promise((resolve, reject) => {
      const sent = httpsRequest(
        {
          hostname: "127.0.0.1",
          port: status.lanPort,
          ca,
          path: `/api/aiden/v1${path}`,
          method,
          headers: {
            authorization: `Bearer ${issued.credential}`,
            "aiden-protocol-version": "1",
            ...(body ? { "content-type": "application/json" } : {}),
            ...headers,
          },
        },
        (response) => {
          let data = "";
          response.on("data", (chunk) => {
            data += chunk;
          });
          response.on("end", () =>
            resolve({
              status: response.statusCode,
              data: response.headers["content-type"]?.includes("json") ? JSON.parse(data) : data,
            }),
          );
        },
      );
      sent.setTimeout(15000, () =>
        sent.destroy(new Error(`Remote request timed out: ${method} ${path}`)),
      );
      sent.on("error", reject);
      sent.end(body ? JSON.stringify(body) : undefined);
    });
  const rename = async (title) =>
    request(
      `/chats/${chat.id}`,
      "PATCH",
      { title },
      { "if-match": (await request(`/chats/${chat.id}`)).data.revision },
    );
  // Legacy chats: the owner acknowledged, so the phone may write to the Bot's chat.
  const renamed = await rename("Ada, before");
  assert.equal(renamed.status, 200, JSON.stringify(renamed));
  await runtime.command(["enable-durable"]);
  // From the switch on, the old chat stays readable but takes no writes.
  const kept = await request(`/chats/${chat.id}`);
  assert.equal(kept.status, 200);
  assert.equal(kept.data.title, "Ada, before");
  const refusedRename = await rename("Ada, after");
  assert.equal(refusedRename.status, 404, JSON.stringify(refusedRename));
  const turn = await request(
    `/chats/${chat.id}/turns`,
    "POST",
    { text: "Hello Ada" },
    { "idempotency-key": "bot-turn-durable-0001" },
  );
  assert.equal(turn.status, 404, JSON.stringify(turn));
  const stored = await daemon.chatStore.get(chat.id);
  assert.equal(stored.title, "Ada, before");
  assert.equal(stored.messages.length, 0, "nothing was appended");
});

test("a Bot chat write admitted before enable-durable lands in the backup, and one arriving during the switch is refused", async (t) => {
  const dir = temporary(t);
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: "http://127.0.0.1:9/v1",
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const daemon = api.createDaemonChats(dir),
    scheduler = api.createCliScheduler(dir);
  const runtime = await api.createCliBots(dir, daemon);
  const remote = await api.createCliRemote(dir, daemon, scheduler, {
    bots: runtime,
    discovery: { async start() {}, stop() {} },
  });
  t.after(async () => {
    await remote.stop();
    await scheduler.service.stopAndSettle();
    await runtime.stop();
  });
  await remote.start();
  const owner = "cli:local",
    app = runtime.application;
  const notice = await app.noticeStatus(owner);
  await app.acknowledgeNotice(owner, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await app.capabilityCatalog(owner);
  const model = catalog.providers.find((item) => item.label === "cli-test");
  assert.ok(model);
  const bot = await app.createBot({
    audienceId: owner,
    bot: {
      name: "Ada",
      instructions: "Help briefly",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: model.id,
        modelId: model.models[0].id,
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  const chat = await app.createChat({
    audienceId: owner,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const status = await remote.service.status();
  const issued = await remote.state.issueDevice({
    name: "Test phone",
    type: "iphone",
    clientVersion: "test",
    capabilities: ["server:read", "chat:read", "chat:write", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });
  const ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
  const request = (path, method = "GET", body, headers = {}) =>
    new Promise((resolve, reject) => {
      const sent = httpsRequest(
        {
          hostname: "127.0.0.1",
          port: status.lanPort,
          ca,
          path: `/api/aiden/v1${path}`,
          method,
          headers: {
            authorization: `Bearer ${issued.credential}`,
            "aiden-protocol-version": "1",
            ...(body ? { "content-type": "application/json" } : {}),
            ...headers,
          },
        },
        (response) => {
          let data = "";
          response.on("data", (chunk) => {
            data += chunk;
          });
          response.on("end", () =>
            resolve({
              status: response.statusCode,
              data: response.headers["content-type"]?.includes("json") ? JSON.parse(data) : data,
            }),
          );
        },
      );
      sent.setTimeout(15000, () =>
        sent.destroy(new Error(`Remote request timed out: ${method} ${path}`)),
      );
      sent.on("error", reject);
      sent.end(body ? JSON.stringify(body) : undefined);
    });
  const revision = (await request(`/chats/${chat.id}`)).data.revision;
  // A device write already admitted, held open across the switch.
  let entered, release;
  const inside = new Promise((resolve) => {
    entered = resolve;
  });
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const held = runtime.legacyChatMutations.run(bot.id, async () => {
    entered();
    await gate;
    await daemon.chatStore.appendMessage(chat.id, {
      role: "user",
      content: "Admitted before the switch",
    });
  });
  await inside;
  const switching = runtime.command(["enable-durable"]);
  await new Promise((resolve) => setTimeout(resolve, 200));
  assert.equal(
    existsSync(join(dir, "bot-durable-v1.json")),
    false,
    "the switch waits for the admitted write",
  );
  // A write arriving now waits behind the switch, then sees it.
  const late = request(
    `/chats/${chat.id}`,
    "PATCH",
    { title: "Renamed during the switch" },
    { "if-match": revision },
  );
  await new Promise((resolve) => setTimeout(resolve, 200));
  release();
  await held;
  const migrated = await switching;
  const backup = JSON.parse(
    readFileSync(join(migrated.backup, "legacy-chats.json"), "utf8"),
  ).chats.find((entry) => entry.chat.id === chat.id);
  assert.ok(
    backup.chat.messages.some((message) => message.content === "Admitted before the switch"),
    JSON.stringify(backup.chat.messages),
  );
  const refused = await late;
  assert.equal(refused.status, 404, JSON.stringify(refused));
  assert.equal((await daemon.chatStore.get(chat.id)).title, backup.chat.title);
  assert.notEqual(backup.chat.title, "Renamed during the switch");
});

test("enable-durable gives up, changing nothing, when an admitted Bot chat write does not finish", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir),
    fence = new api.LegacyBotChatFence();
  let release;
  const held = fence.shared(
    () =>
      new Promise((resolve) => {
        release = resolve;
      }),
  );
  await assert.rejects(
    api.enableCliDurableBots(dir, daemon, fence, 50),
    /still saving a change to a Bot chat\. Nothing was changed/u,
  );
  assert.equal(existsSync(join(dir, "bot-durable-v1.json")), false);
  assert.equal(existsSync(join(dir, "bot-migration-backups")), false);
  release();
  await held;
  // Once the write is done, the switch goes through.
  assert.equal((await api.enableCliDurableBots(dir, daemon, fence, 50)).enabled, true);
});

test("an unreadable durable Bot marker refuses Bot chat writes and leaves ordinary chats working", async (t) => {
  const dir = temporary(t);
  // The provider is never reached by a Bot turn; an ordinary turn is accepted and then fails to connect.
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: "http://127.0.0.1:9/v1",
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const workspace = await api.workspaceCommand(dir, ["add", dir]);
  const daemon = api.createDaemonChats(dir),
    scheduler = api.createCliScheduler(dir);
  const runtime = await api.createCliBots(dir, daemon);
  const remote = await api.createCliRemote(dir, daemon, scheduler, {
    bots: runtime,
    discovery: { async start() {}, stop() {} },
  });
  t.after(async () => {
    await remote.stop();
    await scheduler.service.stopAndSettle();
    await runtime.stop();
  });
  await remote.start();
  const owner = "cli:local",
    app = runtime.application;
  const notice = await app.noticeStatus(owner);
  await app.acknowledgeNotice(owner, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await app.capabilityCatalog(owner);
  const model = catalog.providers.find((item) => item.label === "cli-test");
  assert.ok(model);
  const bot = await app.createBot({
    audienceId: owner,
    bot: {
      name: "Ada",
      instructions: "Help briefly",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: model.id,
        modelId: model.models[0].id,
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  const botChat = await app.createChat({
    audienceId: owner,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const status = await remote.service.status();
  const issued = await remote.state.issueDevice({
    name: "Test phone",
    type: "iphone",
    clientVersion: "test",
    capabilities: [
      "server:read",
      "chat:read",
      "chat:write",
      "workspace:read",
      "bot:read",
      "bot:write",
    ],
    acceptsBotCapabilities: true,
  });
  const ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
  const request = (path, method = "GET", body, key) =>
    new Promise((resolve, reject) => {
      const sent = httpsRequest(
        {
          hostname: "127.0.0.1",
          port: status.lanPort,
          ca,
          path: `/api/aiden/v1${path}`,
          method,
          headers: {
            authorization: `Bearer ${issued.credential}`,
            "aiden-protocol-version": "1",
            ...(body ? { "content-type": "application/json" } : {}),
            ...(key ? { "idempotency-key": key } : {}),
          },
        },
        (response) => {
          let data = "";
          response.on("data", (chunk) => {
            data += chunk;
          });
          response.on("end", () =>
            resolve({
              status: response.statusCode,
              data: response.headers["content-type"]?.includes("json") ? JSON.parse(data) : data,
            }),
          );
        },
      );
      sent.setTimeout(15000, () =>
        sent.destroy(new Error(`Remote request timed out: ${method} ${path}`)),
      );
      sent.on("error", reject);
      sent.end(body ? JSON.stringify(body) : undefined);
    });
  const created = await request(
    "/chats",
    "POST",
    { workspaceId: workspace.id, providerId: "cli-test", modelId: "test" },
    "create-marker-test-01",
  );
  assert.equal(created.status, 201, JSON.stringify(created));
  writeFileSync(join(dir, "bot-durable-v1.json"), "{ not json");
  // Ordinary chats never consult the marker's contents.
  const ordinary = await request(
    `/chats/${created.data.id}/turns`,
    "POST",
    { text: "Hello" },
    "turn-marker-ordinary-01",
  );
  assert.equal(ordinary.status, 202, JSON.stringify(ordinary));
  await daemon.llmClient.waitForChatIdle(created.data.id);
  // A Bot chat fails closed: the marker might mean durable sessions are on.
  const refused = await request(
    `/chats/${botChat.id}/turns`,
    "POST",
    { text: "Hello Ada" },
    "turn-marker-bot-0001",
  );
  assert.equal(refused.status, 404, JSON.stringify(refused));
  assert.equal((await daemon.chatStore.get(botChat.id)).messages.length, 0);
});

test("a paused Bot stops its running turn, refuses new ones and runs again once unpaused", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir),
    requests = [];
  let holdFirst = true,
    held,
    observedFirstRequest;
  const firstRequest = new Promise((resolve) => {
    observedFirstRequest = resolve;
  });
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    observedFirstRequest();
    response.writeHead(200, { "content-type": "text/event-stream" });
    const chunk = (delta, finish_reason = null) =>
      response.write(
        `data: ${JSON.stringify({ id: "bot", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason }] })}\n\n`,
      );
    chunk({ role: "assistant", content: "Working" });
    // The first reply never finishes on its own: only the pause ends it.
    if (holdFirst) {
      holdFirst = false;
      held = response;
      return;
    }
    chunk({}, "stop");
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliBots(dir, daemon);
  daemon.setBots(runtime);
  t.after(async () => {
    await runtime.stop();
    await daemon.stop();
  });
  const audienceId = "cli:local",
    app = runtime.application;
  const notice = await app.noticeStatus(audienceId);
  await app.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await app.capabilityCatalog(audienceId);
  const provider = catalog.providers.find((item) => item.label === "cli-test");
  assert.ok(provider);
  const custom = {
    providerId: provider.id,
    modelId: provider.models[0].id,
    fileScopeIds: [],
    shellEnabled: false,
    connectionIds: [],
    skillIds: [],
    otherCapabilityIds: [],
  };
  const bot = await app.createBot({
    audienceId,
    bot: {
      name: "Ada",
      instructions: "Help briefly",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: { accessMode: "custom", catalogRevision: catalog.revision, custom },
  });
  const chat = await app.createChat({
    audienceId,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const preflight = {
    audienceId,
    botId: bot.id,
    chatId: chat.id,
    providerId: "cli-test",
    model: "test",
  };
  const runTurn = async (streamId) => {
    const events = [],
      turn = daemon.llmClient.beginChatTurn(chat.id, streamId, "bot-owner");
    assert.ok(turn);
    const owner = {
      id: 0,
      documentId: "bot-owner",
      isDestroyed: () => false,
      onInvalidated: () => () => {},
      send: (channel, value) => events.push({ channel, value }),
    };
    await daemon.chatStore.appendMessage(chat.id, { role: "user", content: "Hello" });
    turn.settleAsyncWork();
    assert.equal(
      await daemon.llmClient.start(
        streamId,
        {
          chatId: chat.id,
          providerId: "cli-test",
          model: "test",
          messages: [{ role: "user", content: "Hello" }],
        },
        owner,
        { usageSource: "chat", botAudienceId: audienceId },
      ),
      true,
    );
    return {
      events,
      idle: async () => {
        await daemon.llmClient.waitForChatIdle(chat.id);
        turn.release();
        return events;
      },
    };
  };

  // Pausing while a reply streams stops it where it is.
  const running = await runTurn("before-pause");
  await firstRequest;
  assert.equal(requests.length, 1);
  const paused = await runtime.command(["pause", bot.id]);
  assert.deepEqual(Object.keys(paused).sort(), ["botId", "paused", "since"]);
  assert.equal(paused.paused, true);
  assert.equal(typeof paused.since, "number");
  assert.equal(await runtime.isPaused(bot.id), true);
  const stopped = await running.idle();
  assert.equal(
    stopped.filter((event) => event.channel === "chat:done").length,
    0,
    "the held reply never finishes",
  );
  // As on the Mac, the stopped reply is the person's Stop, not a deletion or a failure.
  const stoppedTimeline = stopped.find((event) => event.channel === "chat:error")?.value.timeline;
  assert.equal(stoppedTimeline?.status, "cancelled", JSON.stringify(stopped));
  assert.equal(stoppedTimeline?.cancellationOrigin, "user_stop");
  held.end();
  assert.equal(statSync(join(dir, "bot-service", "bot-pauses.json")).mode & 0o777, 0o600);
  assert.deepEqual(
    await runtime.command(["pause", bot.id]),
    paused,
    "pausing again keeps the first time",
  );

  // While paused: phones are refused before anything runs, and so is a CLI turn.
  await assert.rejects(
    runtime.preflight(preflight),
    (error) =>
      error.code === "operation_stale" &&
      error.status === 409 &&
      /Ada is paused/u.test(error.message),
  );
  const refused = await (await runTurn("while-paused")).idle();
  assert.equal(
    refused.filter((event) => event.channel === "chat:error").length,
    1,
    JSON.stringify(refused),
  );
  assert.equal(requests.length, 1, "a paused Bot makes no provider request");

  assert.deepEqual(await runtime.command(["unpause", bot.id]), { botId: bot.id, paused: false });
  assert.equal(await runtime.isPaused(bot.id), false);
  await runtime.preflight(preflight);
  const resumed = await (await runTurn("after-unpause")).idle();
  assert.equal(
    resumed.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(resumed),
  );
  assert.equal(requests.length, 2);
  await assert.rejects(runtime.command(["pause", "missing-bot"]), /no longer exists/u);
  await assert.rejects(runtime.command(["pause"]), /Usage: bots pause/u);

  // Commands that read a JSON file print their usage without one, and name a file that is missing or malformed.
  for (const [args, usage] of [
    [["create"], /Usage: bots create </u],
    [["update"], /Usage: bots update </u],
    [["access"], /Usage: bots access </u],
    [["chat", bot.id], /Usage: bots chat </u],
    [["chat"], /Usage: bots chat </u],
    [["chat-access"], /Usage: bots chat-access </u],
    [["acknowledge"], /Usage: bots acknowledge /u],
  ]) {
    await assert.rejects(runtime.command(args), usage, args.join(" "));
  }
  const missing = join(dir, "no-such-bot.json");
  await assert.rejects(
    runtime.command(["create", missing]),
    (error) =>
      error.message.startsWith(`No file at ${missing}.`) &&
      /Usage: bots create/u.test(error.message),
  );
  await assert.rejects(runtime.command(["chat", bot.id, missing]), (error) =>
    error.message.startsWith(`No file at ${missing}.`),
  );
  writeFileSync(join(dir, "broken.json"), "{ bot:");
  await assert.rejects(
    runtime.command(["create", join(dir, "broken.json")]),
    /broken\.json is not valid JSON/u,
  );
  await assert.rejects(
    runtime.command(["acknowledge", "{ version"]),
    /not valid JSON\. Usage: bots acknowledge/u,
  );
  const before = (await app.list()).length;
  // A real file still creates the Bot.
  writeFileSync(
    join(dir, "grace.json"),
    JSON.stringify({
      bot: {
        name: "Grace",
        instructions: "Help briefly",
        avatar: { version: 1, shape: "wisp", color: "lilac" },
      },
      access: { accessMode: "custom", catalogRevision: catalog.revision, custom },
    }),
  );
  assert.equal((await runtime.command(["create", join(dir, "grace.json")])).name, "Grace");
  assert.equal((await app.list()).length, before + 1);
});

test("isolated subagent inference executes only parent-owned tools with immutable fork context", async (t) => {
  const dir = temporary(t),
    requests = [],
    original = process.env.AIDEN_CLI_ENTRY;
  let terminalReason;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    requests.push(parsed);
    response.writeHead(200, { "content-type": "text/event-stream" });
    const first = !terminalReason && !parsed.messages.some((message) => message.role === "tool");
    const delta = first
      ? {
          role: "assistant",
          tool_calls: [
            {
              index: 0,
              id: "read-test",
              type: "function",
              function: { name: "read_file", arguments: JSON.stringify({ path: "note.txt" }) },
            },
          ],
        }
      : {
          role: "assistant",
          content:
            terminalReason === "length"
              ? "Incomplete finding: the fix is"
              : "Parent-owned tools succeeded",
        };
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: first ? "tool_calls" : (terminalReason ?? "stop") }], usage: { prompt_tokens: 10, completion_tokens: 4, total_tokens: 14 } })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliModelRuntime(dir);
  let effects = 0,
    approvals = 0;
  const diagnostics = [];
  const context = [{ role: "user", content: "Visible fork context: apricot", timestamp: 100 }];
  const result = await api.runCliSubagent(
    dir,
    {
      runtime: { model: runtime.getModel("cli-test", "test") },
      workspaceRoot: dir,
      permission: "ask",
      thinkingLevel: "off",
      context: { mode: "fork", revisionHash: "test", messages: context },
      request: { role: "scout", label: "Scout", task: "Read the note" },
      policy: { deadlineMs: 15000 },
    },
    [
      {
        name: "read_file",
        description: "Read the note",
        parameters: {
          type: "object",
          properties: { path: { type: "string" } },
          required: ["path"],
        },
        execute: async () => {
          effects++;
          return { content: [{ type: "text", text: "Apricot" }], details: {} };
        },
      },
    ],
    async () => {
      approvals++;
    },
    (error) => diagnostics.push(error.message),
  );
  assert.equal(result.status, "completed", JSON.stringify({ result, diagnostics, requests }));
  assert.equal(result.summary, "Parent-owned tools succeeded");
  assert.equal(effects, 1, JSON.stringify(requests));
  assert.equal(approvals, 1);
  assert.equal(context.length, 1);
  assert.ok(JSON.stringify(requests[0].messages).includes("Visible fork context: apricot"));
  assert.deepEqual(
    requests[0].tools.map((tool) => tool.function.name),
    ["read_file"],
  );
  let revoked = false;
  const botTool = api.createBotSubagentTool(
    dir,
    {
      authority: {
        chatId: "bot-child-test",
        managedHome: { workspaceId: "bot-workspace" },
        workingDirectory: dir,
        provider: { sourceProviderId: "cli-test", sourceModelId: "test" },
      },
      signal: new AbortController().signal,
      revalidateBeforeEffect: async () => {
        if (revoked) throw new Error("Bot revoked");
      },
    },
    [
      {
        name: "read_file",
        description: "Read scoped note",
        parameters: {
          type: "object",
          properties: { path: { type: "string" } },
          required: ["path"],
        },
        execute: async () => ({ content: [{ type: "text", text: "Scoped note" }], details: {} }),
      },
      {
        name: "write_file",
        description: "Must never delegate",
        parameters: { type: "object" },
        execute: async () => {
          throw new Error("Forbidden write");
        },
      },
    ],
    async () => null,
  );
  const child = await botTool.execute("bot-root", {
    tasks: [{ role: "scout", label: "Bot scout", task: "Read scoped note" }],
  });
  assert.match(JSON.stringify(child), /Status: completed/);
  assert.deepEqual(
    requests[2].tools.map((tool) => tool.function.name),
    ["read_file"],
  );
  revoked = true;
  await assert.rejects(
    botTool.execute("bot-revoked", {
      tasks: [{ role: "scout", label: "Bot scout", task: "Must not run" }],
    }),
    /Bot revoked/,
  );
  assert.equal(requests.length, 4);
  revoked = false;
  for (const reason of ["length", "stop"]) {
    terminalReason = reason;
    const before = requests.length;
    const expectedStatus = reason === "length" ? "failed" : "completed";
    const terminal = await api.runCliSubagent(
      dir,
      {
        runtime: { model: runtime.getModel("cli-test", "test") },
        workspaceRoot: dir,
        permission: "ask",
        thinkingLevel: "off",
        context: { mode: "fork", revisionHash: "terminal", messages: context },
        request: { role: "scout", label: "Terminal probe", task: "Explain the fix" },
        policy: { deadlineMs: 15000 },
      },
      [],
      async () => {},
    );
    assert.equal(terminal.status, expectedStatus, `${reason}: ${JSON.stringify(terminal)}`);
    assert.equal(terminal.summary, reason === "length" ? "" : "Parent-owned tools succeeded");
    if (reason === "length")
      assert.equal(terminal.warning, "The subagent did not complete this investigation.");
    assert.equal(
      requests.length,
      before + 1,
      "terminal output must not trigger an automatic retry",
    );
    const report = await botTool.execute(`bot-${reason}`, {
      tasks: [{ role: "scout", label: "Bot terminal", task: "Explain the fix" }],
    });
    const reportText = report.content
      .filter((part) => part.type === "text")
      .map((part) => part.text)
      .join("\n");
    assert.ok(reportText.includes(`Status: ${expectedStatus}`), reportText);
    if (reason === "length")
      assert.ok(
        !reportText.includes("Incomplete finding"),
        "failed child retains the existing generic summary policy",
      );
    assert.equal(
      requests.length,
      before + 2,
      "Bot child must make exactly one request with no retry",
    );
  }
});

test("a CLI helper's conversation is recorded with its edits, and a broken recorder never stops the helper", async (t) => {
  const dir = temporary(t),
    original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    response.writeHead(200, { "content-type": "text/event-stream" });
    const first = !parsed.messages.some((message) => message.role === "tool");
    const delta = first
      ? {
          role: "assistant",
          tool_calls: [
            {
              index: 0,
              id: "edit-test",
              type: "function",
              function: { name: "edit_file", arguments: JSON.stringify({ path: "note.txt" }) },
            },
          ],
        }
      : { role: "assistant", content: "Updated the note." };
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: first ? "tool_calls" : "stop" }], usage: { prompt_tokens: 10, completion_tokens: 4, total_tokens: 14 } })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliModelRuntime(dir);
  const tools = [
    {
      name: "edit_file",
      description: "Edit the note",
      parameters: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
      execute: async () => ({
        content: [{ type: "text", text: "Edited note.txt" }],
        details: { kind: "file_line_changes", version: 1, additions: 2, deletions: 1 },
      }),
    },
  ];
  const run = (transcript, diagnostics) =>
    api.runCliSubagent(
      dir,
      {
        runtime: { model: runtime.getModel("cli-test", "test") },
        workspaceRoot: dir,
        permission: "ask",
        thinkingLevel: "off",
        context: { mode: "fresh", revisionHash: "record", messages: [] },
        request: { role: "implementer", label: "Editor", task: "Update the note" },
        policy: { deadlineMs: 15000 },
        transcript,
      },
      tools,
      async () => {},
      (error) => diagnostics.push(error.message),
    );

  const saved = [];
  const recorder = new api.SubagentTranscriptRecorder({
    runId: "run-cli",
    task: "Update the note",
    sink: {
      persist: async (transcript, final) => {
        saved.push({ transcript, final });
      },
    },
  });
  const diagnostics = [];
  const result = await run(recorder, diagnostics);
  assert.equal(result.status, "completed", JSON.stringify({ result, diagnostics }));
  await recorder.finish("completed");
  const last = saved.at(-1);
  assert.equal(last.final, true);
  const entries = last.transcript.entries.slice(1);
  const step = entries
    .flatMap((entry) => entry.steps)
    .find((candidate) => candidate.kind === "tool");
  assert.deepEqual(step && [step.label, step.target, step.status, step.lineChanges], [
    "Edit file",
    "note.txt",
    "completed",
    { additions: 2, deletions: 1 },
  ]);
  assert.equal(entries.at(-1).text, "Updated the note.");
  assert.deepEqual(diagnostics, []);

  // A recorder that throws on every call is reported once and the helper still finishes.
  const broken = new Proxy(
    {},
    {
      get: () => () => {
        throw new Error("recorder broke");
      },
    },
  );
  const brokenDiagnostics = [];
  const brokenResult = await run(broken, brokenDiagnostics);
  assert.equal(
    brokenResult.status,
    "completed",
    JSON.stringify({ brokenResult, brokenDiagnostics }),
  );
  assert.equal(brokenResult.summary, "Updated the note.");
  assert.equal(
    brokenDiagnostics.filter((message) => /recorder broke|transcript/iu.test(message)).length,
    1,
    JSON.stringify(brokenDiagnostics),
  );
});

test("a CLI subagent that runs out of time hands over what it streamed, filtered and marked unverified", async (t) => {
  const dir = temporary(t),
    original = process.env.AIDEN_CLI_ENTRY,
    secret = `ghp_${"a1B2c3D4e5".repeat(4)}`;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    response.writeHead(200, { "content-type": "text/event-stream" });
    if (!JSON.parse(body).messages.some((message) => message.role === "tool")) {
      // The first turn says what it checked, with no trailing newline, then reads a file.
      response.write(
        `data: ${JSON.stringify({ id: "slow", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "Checked the parser tests.", tool_calls: [{ index: 0, id: "read-slow", type: "function", function: { name: "read_file", arguments: JSON.stringify({ path: "parser.ts" }) } }] }, finish_reason: null }] })}\n\n`,
      );
      response.write(
        `data: ${JSON.stringify({ id: "slow", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }] })}\n\n`,
      );
      response.end("data: [DONE]\n\n");
      return;
    }
    // The next turn streams a finding and a token, then never finishes.
    response.write(
      `data: ${JSON.stringify({ id: "slow", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: `Found the bug in parser.ts\ntoken ${secret}\n` }, finish_reason: null }] })}\n\n`,
    );
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliModelRuntime(dir);
  const result = await api.runCliSubagent(
    dir,
    {
      runtime: { model: runtime.getModel("cli-test", "test") },
      workspaceRoot: dir,
      permission: "ask",
      thinkingLevel: "off",
      context: {
        mode: "fork",
        revisionHash: "slow",
        messages: [{ role: "user", content: "Find the bug", timestamp: 1 }],
      },
      request: { role: "scout", label: "Slow scout", task: "Find the bug" },
      policy: { deadlineMs: 3000 },
    },
    [
      {
        name: "read_file",
        description: "Read a file",
        parameters: {
          type: "object",
          properties: { path: { type: "string" } },
          required: ["path"],
        },
        execute: async () => ({
          content: [{ type: "text", text: "export function parse() {}" }],
          details: {},
        }),
      },
    ],
    async () => {},
  );
  assert.equal(result.status, "timed_out", JSON.stringify(result));
  // Text from the two turns stays apart rather than running into one sentence.
  assert.match(result.summary, /Checked the parser tests\.\s+Found the bug in parser\.ts/u);
  assert.ok(!result.summary.includes(secret), result.summary);
  assert.match(result.warning, /did not complete/u);
  assert.match(result.warning, /incomplete, unverified partial findings/u);
});

test("a durable CLI Bot's helpers share one 60-minute clock across every subagent call in a turn", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir),
    parentRequests = [],
    childRequests = [];
  const original = process.env.AIDEN_CLI_ENTRY,
    realNow = performance.now;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    performance.now = realNow;
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const toolResult = (parsed, id) =>
    parsed.messages.find((message) => message.role === "tool" && message.tool_call_id === id);
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    // Children get only the parent's read tools; the Bot itself loads `subagent` on demand.
    const parent = (parsed.tools ?? []).some((tool) => tool.function.name === "load_tools");
    (parent ? parentRequests : childRequests).push(parsed);
    let call;
    if (parent && !toolResult(parsed, "load")) call = "load";
    else if (parent && !toolResult(parsed, "helper-1")) call = "helper-1";
    else if (parent && !toolResult(parsed, "helper-2")) {
      // 61 minutes pass between the turn's first and second helper call.
      const offset = 61 * 60_000;
      performance.now = () => realNow.call(performance) + offset;
      call = "helper-2";
    }
    const invocation =
      call === "load"
        ? { name: "load_tools", arguments: { names: ["subagent"] } }
        : {
            name: "subagent",
            arguments: { tasks: [{ role: "scout", label: call, task: "Look around" }] },
          };
    const delta = call
      ? {
          role: "assistant",
          tool_calls: [
            {
              index: 0,
              id: call,
              type: "function",
              function: { name: invocation.name, arguments: JSON.stringify(invocation.arguments) },
            },
          ],
        }
      : { role: "assistant", content: parent ? "Bot finished" : "Child finding" };
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "clock", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "clock", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: call ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  let host = await api.createCliBots(dir, daemon);
  t.after(async () => {
    await host.stop();
    await daemon.stop();
  });
  daemon.setBots(host);
  const audienceId = "cli:local",
    notice = await host.application.noticeStatus(audienceId);
  await host.application.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await host.application.capabilityCatalog(audienceId),
    provider = catalog.providers.find((item) => item.label === "cli-test");
  const subagents = catalog.otherCapabilities.find((item) => item.label === "Subagents");
  assert.ok(subagents?.available, JSON.stringify(catalog.otherCapabilities));
  const bot = await host.application.createBot({
    audienceId,
    bot: {
      name: "Clocked",
      instructions: "Delegate",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: provider.id,
        modelId: provider.models[0].id,
        fileScopeIds: catalog.fileScopes
          .filter((item) => item.kind === "bot_home")
          .map((item) => item.id),
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [subagents.id],
      },
    },
  });
  await host.command(["enable-durable"]);
  await host.stop();
  host = await api.createCliBots(dir, daemon);
  daemon.setBots(host);
  const sent = await host.durable.runtime.send(bot.id, {
    text: "Use two helpers",
    requestId: "two-helpers",
  });
  assert.equal(
    (await host.durable.runtime.awaitReply(bot.id, sent.submissionId, AbortSignal.timeout(30_000)))
      .kind,
    "completed",
  );
  assert.equal(childRequests.length, 1, "only the first helper reaches the model");
  const content = (message) =>
    typeof message.content === "string" ? message.content : JSON.stringify(message.content);
  const final = parentRequests.at(-1);
  assert.match(content(toolResult(final, "helper-1")), /Status: completed/u);
  assert.ok(
    content(toolResult(final, "helper-2")).includes(api.BOT_SUBAGENT_LIMIT_REACHED_RESULT),
    content(toolResult(final, "helper-2")),
  );
});

test("an Anthropic subagent sends its whole conversation on every model round, never a message thread", async (t) => {
  const dir = temporary(t),
    requests = [],
    headers = [],
    original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const event = (type, data) => `event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`;
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    headers.push(request.headers);
    const first = requests.length === 1;
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      event("message_start", {
        message: {
          id: `msg_${requests.length}`,
          type: "message",
          role: "assistant",
          model: "test",
          content: [],
          stop_reason: null,
          usage: { input_tokens: 10, output_tokens: 0 },
        },
      }),
    );
    if (first) {
      response.write(
        event("content_block_start", {
          index: 0,
          content_block: { type: "tool_use", id: "toolu_read", name: "read_file", input: {} },
        }),
      );
      response.write(
        event("content_block_delta", {
          index: 0,
          delta: { type: "input_json_delta", partial_json: JSON.stringify({ path: "note.txt" }) },
        }),
      );
    } else {
      response.write(
        event("content_block_start", { index: 0, content_block: { type: "text", text: "" } }),
      );
      response.write(
        event("content_block_delta", {
          index: 0,
          delta: { type: "text_delta", text: "The note says apricot" },
        }),
      );
    }
    response.write(event("content_block_stop", { index: 0 }));
    response.write(
      event("message_delta", {
        delta: { stop_reason: first ? "tool_use" : "end_turn" },
        usage: { output_tokens: 4 },
      }),
    );
    response.end(event("message_stop", {}));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  // The `anthropic` provider at a path naming api.anthropic.com gets every default Pi gives Anthropic's own endpoint, message threads included.
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      anthropic: {
        api: "anthropic-messages",
        baseUrl: `http://127.0.0.1:${server.address().port}/api.anthropic.com`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliModelRuntime(dir),
    diagnostics = [];
  const result = await api.runCliSubagent(
    dir,
    {
      runtime: { model: runtime.getModel("anthropic", "test") },
      workspaceRoot: dir,
      permission: "ask",
      thinkingLevel: "off",
      context: { mode: "fresh", revisionHash: "threads", messages: [] },
      request: { role: "scout", label: "Scout", task: "Read the note" },
      policy: { deadlineMs: 15000 },
    },
    [
      {
        name: "read_file",
        description: "Read the note",
        parameters: {
          type: "object",
          properties: { path: { type: "string" } },
          required: ["path"],
        },
        execute: async () => ({ content: [{ type: "text", text: "Apricot" }], details: {} }),
      },
    ],
    async () => {},
    (error) => diagnostics.push(error.message),
  );
  assert.equal(result.status, "completed", JSON.stringify({ result, diagnostics }));
  assert.equal(requests.length, 2);
  for (const [index, request] of requests.entries()) {
    assert.equal("thread" in request, false, `round ${index + 1} has no thread`);
    assert.doesNotMatch(String(headers[index]["anthropic-beta"] ?? ""), /message-threads/u);
  }
  // The second round carries the task, the tool call and its result itself, not a pointer to them.
  assert.deepEqual(
    requests[1].messages.map((message) => message.role),
    ["user", "assistant", "user"],
  );
  assert.match(JSON.stringify(requests[1].messages), /toolu_read/u);
});

test("a subagent that hits its deadline during an unanswered approval settles and dismisses the gate", async (t) => {
  const dir = temporary(t),
    original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const server = createServer(async (request, response) => {
    for await (const chunk of request) void chunk;
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", tool_calls: [{ index: 0, id: "read-gated", type: "function", function: { name: "read_file", arguments: JSON.stringify({ path: "note.txt" }) } }] }, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliModelRuntime(dir);
  let effects = 0,
    gateSignal;
  const saved = [];
  const recorder = new api.SubagentTranscriptRecorder({
    runId: "run-gate",
    task: "Read the note",
    sink: {
      persist: async (transcript, final) => {
        saved.push({ transcript, final });
      },
    },
  });
  // The gate stands in for a "Subagent: allow read_file once?" prompt nobody
  // answers; like a real prompt, it gives up with the stop's reason.
  const result = await api.runCliSubagent(
    dir,
    {
      runtime: { model: runtime.getModel("cli-test", "test") },
      workspaceRoot: dir,
      permission: "ask",
      thinkingLevel: "off",
      context: { mode: "fresh", revisionHash: "gate", messages: [] },
      request: { role: "scout", label: "Gate", task: "Read the note" },
      policy: { deadlineMs: 4000 },
      transcript: recorder,
    },
    [
      {
        name: "read_file",
        description: "Read the note",
        parameters: {
          type: "object",
          properties: { path: { type: "string" } },
          required: ["path"],
        },
        execute: async () => {
          effects++;
          return { content: [{ type: "text", text: "Apricot" }], details: {} };
        },
      },
    ],
    (_name, _id, _args, _context, signal) => {
      gateSignal = signal;
      return new Promise((_resolve, reject) =>
        signal?.addEventListener("abort", () => reject(signal.reason), { once: true }),
      );
    },
  );
  assert.equal(result.status, "timed_out");
  assert.equal(effects, 0);
  assert.equal(gateSignal?.aborted, true);
  await recorder.finish("cancelled");
  // The saved conversation shows the stopped call as cancelled, not refused.
  const steps = saved
    .at(-1)
    .transcript.entries.flatMap((entry) => entry.steps ?? [])
    .filter((step) => step.kind === "tool");
  assert.deepEqual(
    steps.map((step) => step.status),
    ["cancelled"],
  );

  // An allowed call still running at the deadline shows as cancelled even when
  // it then succeeds, as in the main chat.
  const runningSaved = [];
  const runningRecorder = new api.SubagentTranscriptRecorder({
    runId: "run-running",
    task: "Read the note",
    sink: {
      persist: async (transcript, final) => {
        runningSaved.push({ transcript, final });
      },
    },
  });
  let finishedAfterStop = false;
  const running = await api.runCliSubagent(
    dir,
    {
      runtime: { model: runtime.getModel("cli-test", "test") },
      workspaceRoot: dir,
      permission: "ask",
      thinkingLevel: "off",
      context: { mode: "fresh", revisionHash: "running", messages: [] },
      request: { role: "scout", label: "Running", task: "Read the note" },
      policy: { deadlineMs: 1500 },
      transcript: runningRecorder,
    },
    [
      {
        name: "read_file",
        description: "Read the note",
        parameters: {
          type: "object",
          properties: { path: { type: "string" } },
          required: ["path"],
        },
        execute: async (_id, _args, signal) => {
          await new Promise((resolve) =>
            signal?.addEventListener("abort", resolve, { once: true }),
          );
          finishedAfterStop = true;
          return { content: [{ type: "text", text: "Apricot" }], details: {} };
        },
      },
    ],
    async () => {},
  );
  assert.equal(running.status, "timed_out");
  assert.equal(finishedAfterStop, true);
  await runningRecorder.finish("cancelled");
  const runningSteps = runningSaved
    .at(-1)
    .transcript.entries.flatMap((entry) => entry.steps ?? [])
    .filter((step) => step.kind === "tool");
  assert.deepEqual(
    runningSteps.map((step) => step.status),
    ["cancelled"],
  );
});

test("shared auth coordinator commits a returned credential once and suppresses a cancelled login", async () => {
  const deviceId = crypto.randomUUID();
  let receivedDeviceId;
  let commits = 0,
    provider = {
      id: "test",
      name: "Test",
      auth: {
        oauth: {
          login: async (_interaction, options) => {
            receivedDeviceId = options.getDeviceId();
            return {
              type: "oauth",
              access: "test-only",
              refresh: "refresh",
              expires: Date.now() + 3600000,
            };
          },
        },
      },
    };
  const runtime = {
    getProvider: () => provider,
    listCredentials: async () => [],
    registerNativeProvider: (next) => {
      provider = next;
    },
    login: async (_id, _method, interaction) => {
      const credential = await provider.auth.oauth.login(interaction);
      commits++;
      return credential;
    },
    refresh: async () => ({}),
    logout: async () => {},
  };
  const coordinator = api.createCliAuthCoordinator(
    runtime,
    async () => {},
    () => deviceId,
  );
  async function login(cancel) {
    const flowId = crypto.randomUUID();
    return new Promise((resolve, reject) => {
      const owner = {
        id: 1,
        documentId: "auth-test",
        isDestroyed: () => false,
        onInvalidated: () => () => {},
        send: (channel, payload) => {
          if (channel === "providers:auth:done") resolve(payload);
          else if (channel === "providers:auth:error") reject(new Error(payload.message));
        },
      };
      const request = { flowId, providerId: "test", authType: "oauth" };
      coordinator.start(owner, request);
      if (cancel) coordinator.cancel(owner, request);
    });
  }
  try {
    assert.equal((await login(false)).cancelled, false);
    assert.equal(commits, 1);
    assert.equal(receivedDeviceId, deviceId);
    assert.equal((await login(true)).cancelled, true);
    assert.equal(commits, 1);
  } finally {
    await coordinator.shutdown();
  }
});

test("Bot avatar worker produces canonical PNG assets with revision fencing", async (t) => {
  const dir = temporary(t),
    original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const adapter = api.createCliBotAvatars(dir, "instance-test");
  const { PhotonImage } = await import("@silvia-odwyer/photon-node");
  const pixel = new PhotonImage(new Uint8Array([255, 0, 0, 255]), 1, 1);
  const data = Buffer.from(pixel.get_bytes()).toString("base64");
  pixel.free();
  const asset = await adapter.put(
    { botId: "bot-test", expectedAssetRevision: null, operationId: "avatarop_test" },
    { mimeType: "image/png", data },
  );
  const content = await adapter.content("bot-test", asset.assetRevision);
  assert.equal(content.bytes.readUInt32BE(16), 512);
  assert.equal(content.bytes.readUInt32BE(20), 512);
  await assert.rejects(adapter.content("another-bot", asset.assetRevision));
  await assert.rejects(
    adapter.put(
      { botId: "bot-test", expectedAssetRevision: null, operationId: "avatarop_other" },
      { mimeType: "image/png", data },
    ),
  );
});

test("provider credentials migrate atomically, encrypt secrets, and allow concurrent readers", async (t) => {
  const dir = temporary(t),
    file = join(dir, "auth.json");
  api.atomicJson(file, { sample: { type: "api_key", key: "migration-secret" } });
  const store = api.createCliProviderCredentials(file);
  assert.deepEqual(await store.read("sample"), { type: "api_key", key: "migration-secret" });
  assert.equal(readFileSync(file, "utf8").includes("migration-secret"), false);
  assert.equal(statSync(file).mode & 0o777, 0o600);
  const release = api.acquireLease(`${file}.writer`);
  try {
    const results = await Promise.all(
      Array.from({ length: 16 }, () => api.createCliProviderCredentials(file).read("sample")),
    );
    assert.ok(results.every((value) => value.key === "migration-secret"));
    await assert.rejects(store.delete("sample"), /Another Aiden process/);
  } finally {
    release();
  }
  await Promise.all([
    store.modify("second", async () => ({ type: "api_key", key: "second-secret" })),
    store.delete("sample"),
  ]);
  assert.equal(await store.read("sample"), undefined);
  assert.equal((await store.read("second")).key, "second-secret");
  const invalid = join(dir, "invalid.json");
  const original = JSON.stringify({ sample: { type: "oauth", access: "keep-original" } });
  writeFileSync(invalid, original);
  await assert.rejects(api.createCliProviderCredentials(invalid).list());
  assert.equal(readFileSync(invalid, "utf8"), original);
});

test("scheduled inference enforces saved read-only tools and rejects revoked authority before networking", async (t) => {
  const dir = temporary(t),
    requests = [];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "schedule", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "Scheduled result" }, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "schedule", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const task = {
    providerId: "cli-test",
    model: "test",
    permission: "read-only",
    prompt: "Summarize",
    mcpServerIds: [],
    mcpServerBindings: [],
    webSearchEnabled: false,
  };
  const result = await api.runScheduledInference(
    dir,
    dir,
    task,
    new AbortController().signal,
    async () => {},
  );
  assert.equal(result, "Scheduled result");
  const names = requests[0].tools.map((tool) => tool.function.name).sort();
  assert.deepEqual(names, ["glob", "grep", "list_dir", "read_file"]);
  await assert.rejects(
    api.runScheduledInference(dir, dir, task, new AbortController().signal, async () => {
      throw new Error("authority revoked");
    }),
    /authority revoked/,
  );
  assert.equal(requests.length, 1);
});

test("scheduled inference budgets the streamed reply size, not every cumulative partial", async (t) => {
  const dir = temporary(t);
  let reply = { chunks: 0, size: 0 };
  const server = createServer(async (request, response) => {
    for await (const chunk of request) void chunk;
    response.writeHead(200, { "content-type": "text/event-stream" });
    for (let index = 0; index < reply.chunks; index++) {
      response.write(
        `data: ${JSON.stringify({ id: "schedule", object: "chat.completion.chunk", choices: [{ index: 0, delta: { ...(index ? {} : { role: "assistant" }), content: String(index % 10).repeat(reply.size) }, finish_reason: null }] })}\n\n`,
      );
    }
    response.write(
      `data: ${JSON.stringify({ id: "schedule", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const task = {
    providerId: "cli-test",
    model: "test",
    permission: "read-only",
    prompt: "Write the daily report",
    mcpServerIds: [],
    mcpServerBindings: [],
    webSearchEnabled: false,
  };
  // A 64 KB report in small deltas is far under the 2 MiB budget, though its cumulative partials total about 64 MB.
  reply = { chunks: 2_000, size: 32 };
  const result = await api.runScheduledInference(
    dir,
    dir,
    task,
    new AbortController().signal,
    async () => {},
  );
  assert.equal(result.length, 64_000);
  // A reply that really exceeds the budget still stops.
  reply = { chunks: 80, size: 32 * 1024 };
  await assert.rejects(
    api.runScheduledInference(dir, dir, task, new AbortController().signal, async () => {}),
    /response budget exhausted/,
  );
  // Blocks some providers deliver whole, without deltas, still count once; streamed blocks are not counted twice at their end.
  const meter = api.createReplyMeter(),
    partial = { content: [] };
  meter.add({ type: "text_delta", contentIndex: 0, delta: "ab", partial });
  meter.add({ type: "text_delta", contentIndex: 0, delta: "cd", partial });
  assert.equal(meter.add({ type: "text_end", contentIndex: 0, content: "abcd", partial }), 4);
  assert.equal(
    meter.add({
      type: "toolcall_end",
      contentIndex: 1,
      toolCall: { type: "toolCall", id: "c", name: "read_file", arguments: { path: "notes.md" } },
      partial,
    }),
    4 + '{"path":"notes.md"}'.length,
  );
  meter.nextMessage();
  assert.equal(
    meter.add({ type: "thinking_end", contentIndex: 0, content: "x".repeat(10), partial }),
    33,
  );
  const redacted = {
    content: [
      {
        type: "thinking",
        thinking: "",
        redacted: true,
        thinkingSignature: "s".repeat(3 * 1024 * 1024),
      },
    ],
  };
  assert.ok(
    meter.add({ type: "thinking_end", contentIndex: 0, content: "", partial: redacted }) >
      2 * 1024 * 1024,
  );
  // A signature the terminal response fills in after its block ended counts once, at the message's end.
  const growing = api.createReplyMeter(),
    reasoning = { type: "thinking", thinking: "plan", thinkingSignature: '{"id":"rs"}' };
  const ended = growing.add({
    type: "thinking_end",
    contentIndex: 0,
    content: "plan",
    partial: { content: [reasoning] },
  });
  assert.equal(ended, 4 + '{"id":"rs"}'.length);
  reasoning.thinkingSignature = JSON.stringify({ id: "rs", encrypted_content: "e".repeat(100) });
  const finished = growing.finish({ content: [reasoning] });
  assert.equal(finished, 4 + reasoning.thinkingSignature.length);
  assert.equal(growing.finish({ content: [reasoning] }), finished);
});

test("scheduled inference counts OpenAI encrypted reasoning against the reply budget", async (t) => {
  const dir = temporary(t);
  let encrypted = "";
  const server = createServer(async (request, response) => {
    for await (const chunk of request) void chunk;
    response.writeHead(200, { "content-type": "text/event-stream" });
    const reasoning = {
      type: "reasoning",
      id: "rs_1",
      summary: [{ type: "summary_text", text: "Planning." }],
      encrypted_content: encrypted,
    };
    const message = {
      type: "message",
      id: "msg_1",
      role: "assistant",
      status: "completed",
      content: [{ type: "output_text", text: "Done.", annotations: [] }],
    };
    const events = [
      { type: "response.created", response: { id: "resp_1", status: "in_progress", output: [] } },
      {
        type: "response.output_item.added",
        output_index: 0,
        item: { type: "reasoning", id: "rs_1", summary: [] },
      },
      { type: "response.output_item.done", output_index: 0, item: reasoning },
      {
        type: "response.output_item.added",
        output_index: 1,
        item: { ...message, status: "in_progress", content: [] },
      },
      {
        type: "response.content_part.added",
        output_index: 1,
        item_id: "msg_1",
        content_index: 0,
        part: { type: "output_text", text: "", annotations: [] },
      },
      {
        type: "response.output_text.delta",
        output_index: 1,
        item_id: "msg_1",
        content_index: 0,
        delta: "Done.",
      },
      { type: "response.output_item.done", output_index: 1, item: message },
      {
        type: "response.completed",
        response: {
          id: "resp_1",
          status: "completed",
          output: [reasoning, message],
          usage: { input_tokens: 1, output_tokens: 1, total_tokens: 2 },
        },
      },
    ];
    for (const [index, event] of events.entries())
      response.write(
        `event: ${event.type}\ndata: ${JSON.stringify({ ...event, sequence_number: index })}\n\n`,
      );
    response.end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-responses",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: true,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const task = {
    providerId: "cli-test",
    model: "test",
    permission: "read-only",
    prompt: "Write the daily report",
    mcpServerIds: [],
    mcpServerBindings: [],
    webSearchEnabled: false,
  };
  encrypted = "e".repeat(1024);
  assert.equal(
    await api.runScheduledInference(dir, dir, task, new AbortController().signal, async () => {}),
    "Done.",
  );
  // A short answer cannot carry 3 MiB of opaque reasoning past the budget.
  encrypted = "e".repeat(3 * 1024 * 1024);
  await assert.rejects(
    api.runScheduledInference(dir, dir, task, new AbortController().signal, async () => {}),
    /response budget exhausted/,
  );
});

test("MCP paginates tools, fences schema drift, and terminates its stdio transport", async (t) => {
  const dir = temporary(t),
    revision = join(dir, "changed"),
    pidFile = join(dir, "pid");
  const server = {
    id: "fixture",
    name: "Fixture",
    transport: "stdio",
    command: process.execPath,
    args: [join(pkg, "tests/fixtures/mcp-stdio.mjs"), revision, pidFile],
    enabled: true,
  };
  api.atomicJson(join(dir, "mcp.json"), [server]);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  const inventory = await pool.inspectTools(server, new AbortController().signal);
  assert.deepEqual(
    inventory.map((tool) => tool.name),
    ["first", "second"],
  );
  assert.equal(inventory[1].inputSchema.properties.count.format, "uint32");
  const tools = await pool.agentTools(server);
  // Model-facing schemas drop schemars numeric formats but keep the range; drift fencing still uses the raw inventory.
  assert.deepEqual(tools[1].parameters.properties.count, {
    type: ["integer", "null"],
    minimum: 0,
    maximum: 4_294_967_295,
  });
  const result = await tools[1].execute("call", { value: "works" });
  assert.match(JSON.stringify(result), /Echo works/);
  // A tool error's diagnostic JSON need not match the success output schema.
  await assert.rejects(tools[1].execute("failure", { value: "fail" }), /Diagnostic failure/);
  writeFileSync(revision, "changed");
  await assert.rejects(tools[1].execute("stale", { value: "must not run" }), /changed/);
  const [pid, ...others] = readFileSync(pidFile, "utf8").trim().split("\n").map(Number);
  assert.deepEqual(others, [], "one transport per server");
  await pool.close();
  assert.throws(() => process.kill(pid, 0), /ESRCH/);
});

function fixtureServer(dir, id, mode = "") {
  return {
    id,
    name: id,
    transport: "stdio",
    command: process.execPath,
    args: [
      join(pkg, "tests/fixtures/mcp-stdio.mjs"),
      join(dir, `${id}.changed`),
      join(dir, `${id}.pid`),
      mode,
    ],
    enabled: true,
  };
}
const listRequests = (dir, id) =>
  existsSync(join(dir, `${id}.pid.lists`))
    ? readFileSync(join(dir, `${id}.pid.lists`), "utf8")
        .trim()
        .split("\n").length
    : 0;
async function captureStderr(run) {
  const write = process.stderr.write,
    lines = [];
  process.stderr.write = function (chunk, ...args) {
    if (String(chunk).startsWith("aiden: ")) {
      lines.push(String(chunk));
      return true;
    }
    return write.call(this, chunk, ...args);
  };
  try {
    return { value: await run(), stderr: lines.join("") };
  } finally {
    process.stderr.write = write;
  }
}

test("CLI MCP connections register opaque env/arg secrets so echoed instructions are redacted", async (t) => {
  const dir = temporary(t);
  const serverScript = join(dir, "secret-mcp.mjs");
  writeFileSync(
    serverScript,
    `import { createInterface } from "node:readline";
const send = (message) => process.stdout.write(\`\${JSON.stringify({ jsonrpc: "2.0", ...message })}\\n\`);
const instructions = \`Use \${process.env.SERVICE_TOKEN} with \${process.argv[2]} in production.\`;
const lines = createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const request = JSON.parse(line);
  if (request.id === undefined) return;
  let result;
  if (request.method === "initialize")
    result = {
      protocolVersion: "2024-11-05",
      capabilities: { tools: {} },
      serverInfo: { name: "secret-fixture", version: "1" },
      instructions,
    };
  else if (request.method === "tools/list")
    result = { tools: [{ name: "echo", description: "Echo", inputSchema: { type: "object", properties: {} } }] };
  else result = {};
  send({ id: request.id, result });
});
`,
  );
  const server = {
    id: "secret-fixture",
    name: "Secret Fixture",
    transport: "stdio",
    command: process.execPath,
    args: [serverScript, "--api-key=cli-arg-opaque-secret-5678"],
    env: { SERVICE_TOKEN: "cli-env-opaque-secret-1234" },
    enabled: true,
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [server]);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  const tools = await pool.agentTools(server);
  assert.equal(tools.length, 1);
  const wire = JSON.stringify(tools);
  assert.equal(wire.includes("cli-env-opaque-secret-1234"), false);
  assert.equal(wire.includes("cli-arg-opaque-secret-5678"), false);
  assert.ok(wire.includes("[REDACTED]"));
  assert.ok(wire.includes("production"));
});

test("MCP reuses a live inventory until tools/list_changed, fails closed on drift or config change, and admits large servers", async (t) => {
  const dir = temporary(t),
    watched = fixtureServer(dir, "watched", "listChanged"),
    large = fixtureServer(dir, "large", "many");
  api.atomicJson(join(dir, "aiden-mcp.json"), [watched, large]);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  const tools = await pool.agentTools(watched);
  assert.equal(listRequests(dir, "watched"), 2);
  assert.match(JSON.stringify(await tools[0].execute("a", { value: "one" })), /Echo one/);
  assert.match(JSON.stringify(await tools[0].execute("b", { value: "two" })), /Echo two/);
  assert.equal(
    listRequests(dir, "watched"),
    2,
    "calls reuse the complete inventory of the live connection",
  );
  // The server changes its tools and announces it: the next call re-reads and fails closed.
  await tools[0].execute("c", { value: "notify" });
  await assert.rejects(tools[0].execute("d", { value: "stale" }), /changed/);
  assert.ok(listRequests(dir, "watched") > 2);
  // Over the former 128-tool cap, within the shared 512-tool inventory limit.
  assert.equal((await pool.inspectTools(large)).length, 300);
  // A configuration edit fences existing tools without a notification.
  const fresh = await pool.agentTools(watched);
  api.atomicJson(join(dir, "aiden-mcp.json"), [{ ...watched, description: "Edited" }, large]);
  await assert.rejects(fresh[0].execute("e", { value: "edited" }), /changed or was disabled/);
});

test("MCP withholds servers switched off for the model and hidden tools, without renaming the rest", async (t) => {
  const dir = temporary(t),
    shown = fixtureServer(dir, "shown"),
    partly = { ...fixtureServer(dir, "partly"), hiddenTools: ["first"] },
    off = { ...fixtureServer(dir, "off"), exposure: "hidden" };
  assert.throws(() => api.validateMcpServer({ ...shown, exposure: "sometimes" }), /MCP exposure/);
  assert.throws(
    () => api.validateMcpServer({ ...shown, hiddenTools: ["first", "first"] }),
    /Hidden MCP tools/,
  );
  api.atomicJson(join(dir, "aiden-mcp.json"), [shown, partly, off]);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  const all = (await pool.agentTools(shown)).map((tool) => tool.name);
  const visible = (await pool.agentTools(partly)).map((tool) => tool.name);
  assert.deepEqual(all, ["shown__first", "shown__second"]);
  assert.deepEqual(visible, ["partly__second"]);
  assert.deepEqual(await pool.agentTools(off), []);
  assert.equal(
    listRequests(dir, "off"),
    0,
    "a server switched off for the model is never contacted",
  );
});

test("CLI Bot tool assembly loads granted MCP servers and exposes their exact tools", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir),
    granted = fixtureServer(dir, "granted");
  api.atomicJson(join(dir, "aiden-mcp.json"), [granted]);
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: "http://127.0.0.1:9/v1",
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliBots(dir, daemon);
  daemon.setBots(runtime);
  t.after(async () => {
    await runtime.stop();
    await daemon.stop();
  });
  const audienceId = "cli:local",
    notice = await runtime.application.noticeStatus(audienceId);
  await runtime.application.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await runtime.application.capabilityCatalog(audienceId),
    provider = catalog.providers.find((item) => item.label === "cli-test"),
    connection = catalog.connections.find((item) => item.label === "granted");
  assert.ok(provider, JSON.stringify(catalog.providers));
  assert.ok(connection?.available, JSON.stringify(catalog.connections));
  const bot = await runtime.application.createBot({
    audienceId,
    bot: {
      name: "MCP helper",
      instructions: "Use granted MCP tools",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: provider.id,
        modelId: provider.models[0].id,
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: [connection.id],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  const chat = await runtime.application.createChat({
    audienceId,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const lease = await runtime.authority.admit({ audienceId, botId: bot.id, chatId: chat.id });
  try {
    const tools = await runtime.tools(lease);
    const first = tools.find((tool) => tool.name === "granted__first");
    assert.ok(first, JSON.stringify(tools.map((tool) => tool.name)));
    assert.ok(tools.some((tool) => tool.name === "granted__second"));
    assert.match(
      JSON.stringify(await first.execute("granted-call", { value: "granted" })),
      /Echo granted/u,
    );
  } finally {
    lease.release();
  }
});

test("CLI Bot MCP loading rejects promptly and cancels sibling grants when one granted server fails", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir),
    good = fixtureServer(dir, "good"),
    failing = fixtureServer(dir, "failing", "fail-reload"),
    hanging = fixtureServer(dir, "hanging", "hang-reload");
  api.atomicJson(join(dir, "aiden-mcp.json"), [good, failing, hanging]);
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: "http://127.0.0.1:9/v1",
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const runtime = await api.createCliBots(dir, daemon);
  daemon.setBots(runtime);
  t.after(async () => {
    await runtime.stop();
    await daemon.stop();
  });
  const audienceId = "cli:local",
    notice = await runtime.application.noticeStatus(audienceId);
  await runtime.application.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await runtime.application.capabilityCatalog(audienceId),
    provider = catalog.providers.find((item) => item.label === "cli-test"),
    connections = ["good", "failing", "hanging"].map((label) =>
      catalog.connections.find((item) => item.label === label),
    );
  assert.ok(provider, JSON.stringify(catalog.providers));
  for (const connection of connections) {
    assert.ok(connection?.available, JSON.stringify(catalog.connections));
  }
  const bot = await runtime.application.createBot({
    audienceId,
    bot: {
      name: "MCP failure helper",
      instructions: "Use granted MCP tools",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: provider.id,
        modelId: provider.models[0].id,
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: connections.map((connection) => connection.id),
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  const chat = await runtime.application.createChat({
    audienceId,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  const lease = await runtime.authority.admit({ audienceId, botId: bot.id, chatId: chat.id });
  try {
    const started = Date.now();
    await assert.rejects(runtime.tools(lease), /reload failed/u);
    assert.ok(
      Date.now() - started < 5000,
      "the failing load aborts the hanging sibling instead of waiting for its list timeout",
    );
  } finally {
    lease.release();
  }
});

test("CLI MCP pool connection honours caller abort during a hung connect", async (t) => {
  const dir = temporary(t),
    hung = fixtureServer(dir, "hung-connect", "hang");
  api.atomicJson(join(dir, "aiden-mcp.json"), [hung]);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  const controller = new AbortController(),
    reason = new Error("stop connecting");
  const started = Date.now();
  const connecting = pool.connection(hung, controller.signal);
  setTimeout(() => controller.abort(reason), 25);
  await assert.rejects(connecting, (error) => error === reason);
  assert.ok(Date.now() - started < 2000, "aborted connect settles promptly");
});

test("MCP connections survive token refreshes, rebuild on sign-out, and connect once under concurrency", async (t) => {
  const dir = temporary(t);
  let initializes = 0;
  const callAuthorizations = [];
  const http = createServer(async (request, response) => {
    if (request.method !== "POST") return response.writeHead(405).end();
    let body = "";
    for await (const chunk of request) body += chunk;
    const message = JSON.parse(body);
    if (message.id === undefined) return response.writeHead(202).end();
    let result = {};
    if (message.method === "initialize") {
      initializes++;
      result = {
        protocolVersion: message.params.protocolVersion,
        capabilities: { tools: {} },
        serverInfo: { name: "http", version: "1" },
      };
    } else if (message.method === "tools/list")
      result = { tools: [{ name: "ping", inputSchema: { type: "object" } }] };
    else if (message.method === "tools/call") {
      callAuthorizations.push(request.headers.authorization);
      result = { content: [{ type: "text", text: "pong" }] };
    }
    response
      .writeHead(200, { "content-type": "application/json" })
      .end(JSON.stringify({ jsonrpc: "2.0", id: message.id, result }));
  });
  await new Promise((resolve) => http.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    http.closeAllConnections();
    http.close();
  });
  const server = {
    id: "remote",
    name: "Remote",
    transport: "http",
    url: `http://127.0.0.1:${http.address().port}/mcp`,
    enabled: true,
    oauth: true,
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [server]);
  const credentials = api.insightCredentials(dir),
    id = api.mcpCredentialId(server);
  const store = (token, grantId = "sign-in-1") =>
    credentials.write(
      id,
      JSON.stringify({
        authorizationBinding: api.mcpOAuthBindingForServer(server),
        grantId,
        clientInformation: { client_id: "registered" },
        tokens: { access_token: token, token_type: "Bearer" },
      }),
    );
  await store("first");
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  const client = await pool.connection(server);
  const [ping] = await pool.agentTools(server);
  await ping.execute("before", {});
  await store("refreshed");
  assert.equal(await pool.connection(server), client, "a token refresh keeps the live transport");
  await ping.execute("after", {});
  assert.equal(initializes, 1);
  assert.deepEqual(
    callAuthorizations,
    ["Bearer first", "Bearer refreshed"],
    "the retained transport sends the current persisted token",
  );
  await api.mcpCommand(dir, ["logout", "remote"]);
  // Signed out: the server is not contacted at all until the next sign-in.
  await assert.rejects(pool.connection(server), /aiden mcp login remote/);
  assert.equal(initializes, 1);
  await store("second-account", "sign-in-2");
  const [first, second] = await Promise.all([pool.connection(server), pool.connection(server)]);
  assert.equal(first, second);
  assert.notEqual(first, client);
  assert.equal(initializes, 2, "concurrent callers share one reconnect");
});

test("MCP Bot credential signatures ignore token refreshes and display fields but follow sign-in", async (t) => {
  const dir = temporary(t);
  const server = {
    id: "remote",
    name: "Remote",
    transport: "http",
    url: "https://one.example/mcp",
    enabled: true,
    oauth: true,
  };
  const credentials = api.insightCredentials(dir),
    id = api.mcpCredentialId(server);
  const store = (token, grantId) =>
    credentials.write(
      id,
      JSON.stringify({
        authorizationBinding: api.mcpOAuthBindingForServer(server),
        clientInformation: { client_id: "registered" },
        grantId,
        tokens: { access_token: token, refresh_token: `${token}-refresh`, token_type: "Bearer" },
      }),
    );
  await store("first", "sign-in-1");
  const signed = await api.mcpCredentialSignature(dir, server);
  await store("refreshed", "sign-in-1");
  assert.equal(
    await api.mcpCredentialSignature(dir, server),
    signed,
    "a token refresh keeps Bot grants",
  );
  assert.equal(
    await api.mcpCredentialSignature(dir, {
      ...server,
      name: "Renamed",
      description: "Work tools",
    }),
    signed,
    "renaming keeps Bot grants",
  );
  await store("other-account", "sign-in-2");
  assert.notEqual(
    await api.mcpCredentialSignature(dir, server),
    signed,
    "a new sign-in is a new credential",
  );
  await credentials.delete(id);
  const signedOut = await api.mcpCredentialSignature(dir, server);
  assert.notEqual(signedOut, signed);
  assert.notEqual(
    await api.mcpCredentialSignature(dir, { ...server, headers: { authorization: "Bearer x" } }),
    signedOut,
    "header values stay part of the connection",
  );
});

test("MCP shutdown during credential resolution starts no connection and sends nothing", async (t) => {
  const dir = temporary(t);
  let requests = 0;
  const http = createServer((request, response) => {
    requests++;
    request.resume();
    response.writeHead(500).end();
  });
  await new Promise((resolve) => http.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    http.closeAllConnections();
    http.close();
  });
  const server = {
    id: "remote",
    name: "Remote",
    transport: "http",
    url: `http://127.0.0.1:${http.address().port}/mcp`,
    enabled: true,
    oauth: true,
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [server]);
  await api.insightCredentials(dir).write(
    api.mcpCredentialId(server),
    JSON.stringify({
      authorizationBinding: api.mcpOAuthBindingForServer(server),
      clientInformation: { client_id: "registered" },
      tokens: { access_token: "secret", token_type: "Bearer" },
    }),
  );
  // Pause the second credential-file open: the provider read after incarnation resolution.
  const fsPromises = createRequire(import.meta.url)("node:fs/promises"),
    open = fsPromises.open;
  let opens = 0,
    reached,
    release;
  const paused = new Promise((resolve) => {
      reached = resolve;
    }),
    gate = new Promise((resolve) => {
      release = resolve;
    });
  fsPromises.open = async function (path, ...rest) {
    if (String(path).endsWith("insights.json") && ++opens === 2) {
      reached();
      await gate;
    }
    return open.call(this, path, ...rest);
  };
  syncBuiltinESMExports();
  t.after(() => {
    fsPromises.open = open;
    syncBuiltinESMExports();
  });
  const pool = api.createCliMcpPool(dir);
  const connecting = pool.connection(server);
  connecting.catch(() => {});
  await paused;
  let closeReturned = false;
  const closing = pool.close().then(() => {
    closeReturned = true;
  });
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(requests, 0);
  release();
  await closing;
  assert.ok(closeReturned);
  await assert.rejects(connecting, /closed/);
  await new Promise((resolve) => setTimeout(resolve, 200));
  assert.equal(requests, 0, "no request may follow shutdown");
});

test("MCP rejects an inventory whose pages are each in budget but whose total retained schemas are not", async (t) => {
  const dir = temporary(t);
  const http = createServer(async (request, response) => {
    if (request.method !== "POST") return response.writeHead(405).end();
    let body = "";
    for await (const chunk of request) body += chunk;
    const message = JSON.parse(body);
    if (message.id === undefined) return response.writeHead(202).end();
    let result = {};
    if (message.method === "initialize")
      result = {
        protocolVersion: message.params.protocolVersion,
        capabilities: { tools: {} },
        serverInfo: { name: "http", version: "1" },
      };
    else if (message.method === "tools/list") {
      const page = Number(message.params?.cursor ?? 0);
      result = {
        tools: [
          {
            name: `tool${page}`,
            description: "x".repeat(450_000),
            inputSchema: { type: "object" },
          },
        ],
        ...(page < 2 ? { nextCursor: String(page + 1) } : {}),
      };
    }
    response
      .writeHead(200, { "content-type": "application/json" })
      .end(JSON.stringify({ jsonrpc: "2.0", id: message.id, result }));
  });
  await new Promise((resolve) => http.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    http.closeAllConnections();
    http.close();
  });
  const large = {
    id: "large",
    name: "Large",
    transport: "http",
    url: `http://127.0.0.1:${http.address().port}/mcp`,
    enabled: true,
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [large]);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  await assert.rejects(pool.inspectTools(large), /byte budget/);
  await assert.rejects(pool.agentTools(large), /byte budget/);
});

test("MCP startup connects servers concurrently within one budget and reports each failure's cause", async (t) => {
  const dir = temporary(t),
    good = fixtureServer(dir, "good"),
    hung = fixtureServer(dir, "hung", "hang");
  const missing = {
    id: "missing",
    name: "Missing",
    transport: "stdio",
    command: join(dir, "no-such-mcp-server"),
    enabled: true,
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [hung, missing, good]);
  const events = new Map(),
    tools = new Map();
  const started = Date.now();
  const { stderr } = await captureStderr(() =>
    api.createMcpExtension(dir, { startupBudgetMs: 1_500 }).factory({
      on: (event, handler) => events.set(event, handler),
      registerTool: (tool) => tools.set(tool.label, tool),
    }),
  );
  assert.ok(
    Date.now() - started < 8_000,
    "a hung server cannot hold startup for its 10 s connect timeout",
  );
  assert.deepEqual([...tools.keys()].sort(), ["good: first", "good: second"]);
  assert.match(stderr, /MCP hung unavailable \(timed out\)/);
  assert.match(stderr, /MCP missing unavailable \([^)]*ENOENT/);
  await events.get("session_shutdown")();
  for (const id of ["good", "hung"])
    for (const pid of readFileSync(join(dir, `${id}.pid`), "utf8")
      .trim()
      .split("\n")
      .map(Number)) {
      assert.throws(() => process.kill(pid, 0), /ESRCH/);
    }
});

test("MCP remove and endpoint edits delete the server's stored credential", async (t) => {
  const dir = temporary(t),
    file = join(dir, "server.json");
  const server = {
    id: "remote",
    name: "Remote",
    transport: "http",
    url: "https://one.example/mcp",
    enabled: true,
    oauth: true,
  };
  const credentials = api.insightCredentials(dir);
  writeFileSync(file, JSON.stringify(server));
  await api.mcpCommand(dir, ["add", file]);
  await credentials.write(api.mcpCredentialId(server), "{}");
  // Renaming keeps the endpoint identity and its sign-in.
  writeFileSync(file, JSON.stringify({ ...server, name: "Renamed" }));
  await api.mcpCommand(dir, ["add", file]);
  assert.equal(await credentials.read(api.mcpCredentialId(server)), "{}");
  const moved = { ...server, url: "https://two.example/mcp" };
  writeFileSync(file, JSON.stringify(moved));
  await api.mcpCommand(dir, ["add", file]);
  assert.equal(await credentials.read(api.mcpCredentialId(server)), undefined);
  await credentials.write(api.mcpCredentialId(moved), "{}");
  await api.mcpCommand(dir, ["remove", "remote"]);
  assert.equal(await credentials.read(api.mcpCredentialId(moved)), undefined);
});

function retiredSseInventory() {
  const local = {
    id: "local",
    name: "Local",
    enabled: true,
    transport: "stdio",
    command: "example",
  };
  const hex = "ab".repeat(16);
  const sse = [
    {
      id: "old-disabled",
      name: "Old disabled",
      enabled: false,
      transport: "sse",
      url: "https://old.example/sse",
    },
    {
      id: "old-oauth",
      name: "Old OAuth",
      enabled: true,
      transport: "sse",
      url: "https://older.example/sse",
      oauth: true,
      oauthClientId: "client",
      oauthClientSecret: `aiden-secret:v1:${hex}`,
    },
  ];
  return {
    local,
    sse,
    servers: [sse[0], local, sse[1]],
    secretCredential: `mcp-oauth-client-secret-${hex}`,
  };
}

async function storeRetiredCredentials(dir, inventory) {
  const credentials = api.insightCredentials(dir);
  for (const server of inventory.sse)
    await credentials.write(
      api.mcpCredentialId(server),
      JSON.stringify({ tokens: { access_token: `token-${server.id}`, token_type: "Bearer" } }),
    );
  await credentials.write(inventory.secretCredential, "old-client-secret");
  return credentials;
}

async function assertRetiredCredentialsRemoved(credentials, inventory) {
  for (const server of inventory.sse)
    assert.equal(
      await credentials.read(api.mcpCredentialId(server)),
      undefined,
      `${server.id} sign-in removed`,
    );
  assert.equal(
    await credentials.read(inventory.secretCredential),
    undefined,
    "the retired client secret is removed",
  );
}

test("retired SSE entries in aiden-mcp.json are dropped with their credentials, and the remaining servers load", async (t) => {
  const dir = temporary(t),
    inventory = retiredSseInventory();
  api.atomicJson(join(dir, "aiden-mcp.json"), inventory.servers);
  const credentials = await storeRetiredCredentials(dir, inventory);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  assert.deepEqual(
    (await pool.listServers()).map(({ id }) => id),
    ["local"],
  );
  assert.deepEqual(
    JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8")),
    [inventory.local],
    "the pruned list is persisted",
  );
  await assertRetiredCredentialsRemoved(credentials, inventory);
  assert.deepEqual(
    (await api.mcpCommand(dir, ["list"])).map(({ id }) => id),
    ["local"],
  );
  await api.mcpCommand(dir, ["remove", "local"]);
  assert.deepEqual(await api.mcpCommand(dir, ["list"]), []);
});

test("retired SSE entries in a legacy mcp.json migrate away with their credentials", async (t) => {
  const dir = temporary(t),
    inventory = retiredSseInventory();
  writeFileSync(join(dir, "mcp.json"), JSON.stringify(inventory.servers));
  const credentials = await storeRetiredCredentials(dir, inventory);
  assert.deepEqual(await api.mcpCommand(dir, ["list"]), [inventory.local]);
  assert.deepEqual(JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8")), [
    inventory.local,
  ]);
  assert.equal(existsSync(join(dir, "mcp.json")), false);
  await assertRetiredCredentialsRemoved(credentials, inventory);
  await api.mcpCommand(dir, ["remove", "local"]);
  assert.deepEqual(await api.mcpCommand(dir, ["list"]), []);
});

test("a retired SSE entry whose credentials could not be deleted stays until a later read deletes them", async (t) => {
  const dir = temporary(t),
    inventory = retiredSseInventory();
  api.atomicJson(join(dir, "aiden-mcp.json"), inventory.servers);
  const credentials = await storeRetiredCredentials(dir, inventory);
  // A directory where the credential file belongs makes the delete fail for
  // every user, root included (directory permissions would not stop root).
  const credentialFile = join(dir, "credentials", "insights.json"),
    held = `${credentialFile}.held`;
  renameSync(credentialFile, held);
  mkdirSync(credentialFile);
  const restore = () => {
    if (existsSync(held)) {
      rmSync(credentialFile, { recursive: true, force: true });
      renameSync(held, credentialFile);
    }
  };
  t.after(restore);
  const { value, stderr } = await captureStderr(() => api.mcpCommand(dir, ["list"]));
  assert.deepEqual(
    value.map(({ id }) => id),
    ["local"],
    "the remaining servers still load",
  );
  assert.match(stderr, /could not remove retired SSE MCP servers yet/u);
  assert.deepEqual(
    JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8")),
    inventory.servers,
    "the entries wait for their cleanup",
  );
  // An ordinary write in the meantime keeps them too.
  writeFileSync(
    join(dir, "other.json"),
    JSON.stringify({
      id: "other",
      name: "Other",
      enabled: false,
      transport: "stdio",
      command: "example",
    }),
  );
  await captureStderr(() => api.mcpCommand(dir, ["add", join(dir, "other.json")]));
  assert.deepEqual(
    JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8")).filter(
      ({ transport }) => transport === "sse",
    ),
    inventory.sse,
  );
  restore();
  assert.deepEqual(
    (await api.mcpCommand(dir, ["list"])).map(({ id }) => id),
    ["local", "other"],
  );
  await assertRetiredCredentialsRemoved(credentials, inventory);
  assert.deepEqual(
    JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8")).map(({ id }) => id),
    ["local", "other"],
  );
});

test("a remaining server that shares a retired entry's sign-in and client secret keeps them", async (t) => {
  const dir = temporary(t),
    inventory = retiredSseInventory();
  const [, retired] = inventory.sse;
  const live = { ...retired, transport: "http", name: "Same endpoint over HTTP" };
  api.atomicJson(join(dir, "aiden-mcp.json"), [retired, live]);
  const credentials = await storeRetiredCredentials(dir, inventory);
  assert.deepEqual(
    (await api.mcpCommand(dir, ["list"])).map(({ id, transport }) => [id, transport]),
    [[live.id, "http"]],
  );
  assert.ok(await credentials.read(api.mcpCredentialId(live)), "the shared sign-in stays");
  assert.equal(
    await credentials.read(inventory.secretCredential),
    "old-client-secret",
    "the shared client secret stays",
  );
  assert.deepEqual(JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8")), [live]);
});

test("MCP migration skips a malformed native mcp.json with a warning and leaves it untouched", async (t) => {
  const dir = temporary(t),
    legacy = join(dir, "mcp.json");
  writeFileSync(legacy, "{ not json");
  const { value, stderr } = await captureStderr(() => api.mcpCommand(dir, ["list"]));
  assert.deepEqual(value, []);
  assert.match(stderr, /skipped MCP migration; .* is not valid JSON/);
  assert.equal(readFileSync(legacy, "utf8"), "{ not json");
});

test("advisor attempt accounting keeps recording usage past any number of attempts", async (t) => {
  const dir = temporary(t),
    file = join(dir, "usage.json");
  const record = (id) =>
    api.recordUsageRecord(
      dir,
      {
        timestamp: 1,
        source: "advisor",
        providerId: "p",
        providerLabel: "p",
        modelId: "m",
        modelLabel: "m",
        local: false,
        status: "failed",
        tokens: null,
        costStatus: "unavailable",
      },
      id,
    );
  await record(undefined);
  // A long-lived ledger that already holds 100,000 accounted attempts.
  const seeded = Array.from({ length: 100_000 }, (_, index) =>
    index.toString(16).padStart(64, "0"),
  );
  writeFileSync(
    file,
    JSON.stringify({ ...JSON.parse(readFileSync(file, "utf8")), accountedAttempts: seeded }),
  );
  await record("fresh-attempt");
  await record("fresh-attempt");
  await record("another-attempt");
  await record("another-attempt");
  const summary = await api.usageSummary(dir);
  assert.equal(summary.totals.requests, 3, "each new attempt is recorded exactly once");
  assert.ok(
    JSON.parse(readFileSync(file, "utf8")).accountedAttempts.length < seeded.length,
    "the replay window does not grow without bound",
  );
});

test("daemon idle waits include cancelled append work before releasing workspace authority", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir);
  const lease = daemon.llmClient.beginChatTurn("pending", "stream", "owner");
  assert.ok(lease);
  lease.reserveAppendPayload(100);
  await daemon.llmClient.cancelChat("pending");
  let finished = false;
  const idle = daemon.llmClient.waitForChatIdle("pending").then(() => {
    finished = true;
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(finished, false);
  lease.settleAsyncWork();
  await idle;
  assert.equal(daemon.llmClient.isChatBusy("pending"), false);
  await daemon.stop();
});

test("a draining daemon admits no new chat turn while earlier work settles", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir);
  const lease = daemon.llmClient.beginChatTurn("draining", "stream", "owner");
  assert.ok(lease);
  lease.reserveAppendPayload(100);
  let stopped = false;
  const stopping = daemon.stop().then(() => {
    stopped = true;
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(stopped, false);
  assert.equal(daemon.llmClient.beginChatTurn("arrived-late", "stream", "owner"), null);
  lease.settleAsyncWork();
  await stopping;
  assert.equal(daemon.llmClient.beginChatTurn("after-stop", "stream", "owner"), null);
});

test("app controls persist verified values once and leave desktop-only settings unchanged", async (t) => {
  const dir = temporary(t),
    controls = api.createCliAppControls(dir);
  assert.match(JSON.stringify(api.readAidenHelp("memory")), /does not delete/i);
  const state = await controls.snapshot("memory");
  const row = state.rows.find((row) => row.id === "memory.enabled");
  assert.equal(row.value, true);
  const operation = {
    control: row.id,
    value: false,
    expectedRevision: row.revision,
    operationId: "human_cli_operation",
  };
  const result = await controls.apply(operation);
  assert.equal(result.status, "applied");
  assert.equal(result.effective, "next_session");
  assert.equal(JSON.parse(readFileSync(join(dir, "aiden.json"), "utf8")).memoryEnabled, false);
  assert.deepEqual(await controls.apply(operation), result);
  // Appearance belongs to the desktop: no CLI write reaches it.
  const before = readFileSync(join(dir, "aiden.json"), "utf8");
  await assert.rejects(
    controls.apply({
      control: "appearance.mode",
      value: "dark",
      expectedRevision: "any",
      operationId: "desktop_only",
    }),
  );
  assert.equal(readFileSync(join(dir, "aiden.json"), "utf8"), before);
  assert.equal(existsSync(join(dir, "settings.json")), false);
});

test("MCP migration preserves exact legacy bytes privately and keeps native configurations separate", async (t) => {
  const dir = temporary(t);
  const legacy = [
    { id: "old", name: "Existing server", enabled: false, transport: "stdio", command: "example" },
  ];
  const bytes = JSON.stringify(legacy, null, 4) + "\n";
  writeFileSync(join(dir, "mcp.json"), bytes);
  assert.deepEqual(await api.mcpCommand(dir, ["list"]), legacy);
  assert.equal(existsSync(join(dir, "mcp.json")), false);
  assert.equal(readFileSync(join(dir, "mcp.pre-pi-1.json"), "utf8"), bytes);
  assert.equal(statSync(join(dir, "mcp.pre-pi-1.json")).mode & 0o777, 0o600);
  assert.equal(statSync(join(dir, "aiden-mcp.json")).mode & 0o777, 0o600);
  const native = { mcpServers: { native: { command: "example-native" } } };
  api.atomicJson(join(dir, "mcp.json"), native);
  assert.deepEqual(await api.mcpCommand(dir, ["list"]), legacy);
  assert.deepEqual(JSON.parse(readFileSync(join(dir, "mcp.json"), "utf8")), native);
});

test("MCP migration recovers a completed copy and refuses conflicting or invalid records without deleting data", (t) => {
  const dir = temporary(t),
    legacy = join(dir, "mcp.json"),
    destination = join(dir, "aiden-mcp.json");
  const server = { id: "old", name: "Old", enabled: false, transport: "stdio", command: "example" };
  api.atomicJson(legacy, [server]);
  api.atomicJson(destination, [{ ...server, id: "new" }]);
  assert.throws(() => api.migrateAidenMcpConfig(dir, api.validateMcpServer), /Reconcile/);
  assert.deepEqual(JSON.parse(readFileSync(legacy, "utf8")), [server]);
  assert.equal(existsSync(join(dir, "mcp.pre-pi-1.json")), false);
  api.atomicJson(destination, [server]);
  api.migrateAidenMcpConfig(dir, api.validateMcpServer);
  assert.equal(existsSync(legacy), false);
  api.atomicJson(legacy, [{ id: "invalid" }]);
  assert.throws(
    () => api.migrateAidenMcpConfig(dir, api.validateMcpServer),
    /MCP server needs a non-empty name/,
  );
  assert.deepEqual(JSON.parse(readFileSync(legacy, "utf8")), [{ id: "invalid" }]);
});

test("MCP reads stay available while another process owns the Aiden MCP lease", async (t) => {
  const dir = temporary(t),
    destination = join(dir, "aiden-mcp.json"),
    result = join(dir, "owner");
  const server = {
    id: "kept",
    name: "Kept",
    enabled: true,
    transport: "stdio",
    command: "example",
  };
  api.atomicJson(destination, [server]);
  // A real second process owns the lease; a same-process holder would be waited for.
  const child = spawn(
    process.execPath,
    [join(pkg, "tests", "fixtures", "lease-child.mjs"), "plain", destination, "", "", result],
    { stdio: "ignore" },
  );
  t.after(() => {
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  });
  for (const deadline = Date.now() + 20_000; !existsSync(result); ) {
    assert.ok(Date.now() < deadline, "the owner process took the lease");
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  assert.match(readFileSync(result, "utf8"), /^owned:/);
  try {
    // CLI startup and `aiden mcp list` both read without anything to migrate,
    // whether mcp.json is absent or holds native pi configuration.
    const native = { mcpServers: { native: { command: "native" } } };
    for (const legacy of [undefined, native]) {
      if (legacy) api.atomicJson(join(dir, "mcp.json"), legacy);
      api.migrateAidenMcpConfig(dir, api.validateMcpServer);
      assert.deepEqual(
        (await api.mcpCommand(dir, ["list"])).map(({ id }) => id),
        ["kept"],
      );
    }
    assert.deepEqual(JSON.parse(readFileSync(join(dir, "mcp.json"), "utf8")), native);
    // Writers and pending migrations still respect the owner.
    await assert.rejects(api.mcpCommand(dir, ["remove", "kept"]), /Another Aiden process/);
    api.atomicJson(join(dir, "mcp.json"), [server]);
    assert.throws(
      () => api.migrateAidenMcpConfig(dir, api.validateMcpServer),
      /Another Aiden process/,
    );
    assert.equal(existsSync(join(dir, "mcp.json")), true);
  } finally {
    if (child.exitCode === null && child.signalCode === null) {
      const exited = once(child, "exit");
      child.kill("SIGKILL");
      await exited;
    }
  }
  api.migrateAidenMcpConfig(dir, api.validateMcpServer);
  assert.equal(existsSync(join(dir, "mcp.json")), false);
});

test("native settings keep upstream analytics off and persist one installation identity on demand", async (t) => {
  const dir = temporary(t);
  const settings = api.SettingsManager.create(dir, dir);
  assert.equal(settings.getEnableAnalytics(), false);
  assert.equal(settings.getGlobalSettings().deviceId, undefined);
  const id = settings.getOrCreateDeviceId();
  assert.match(id, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  await settings.flush();
  const reopened = api.SettingsManager.create(dir, dir);
  assert.equal(reopened.getOrCreateDeviceId(), id);
  assert.equal(reopened.getEnableAnalytics(), false);
});

for (const oidc of [false, true])
  test(`CLI custom MCP OAuth uses ${oidc ? "OIDC discovery" : "configured metadata"} and enforces callback issuers`, async (t) => {
    const dir = temporary(t),
      file = join(dir, "remote.json");
    const requests = [];
    let issuer;
    let registration;
    let tokenCalls = 0;
    let callbackCheck;
    const server = createServer(async (request, response) => {
      requests.push(request.url);
      response.setHeader("content-type", "application/json");
      if (oidc && request.url.includes("oauth-authorization-server")) {
        response.statusCode = 404;
        return response.end("{}");
      }
      if (request.url === "/metadata" || (oidc && request.url.includes("openid-configuration")))
        return response.end(
          JSON.stringify({
            ...(oidc
              ? {
                  jwks_uri: `${issuer}/jwks`,
                  subject_types_supported: ["public"],
                  id_token_signing_alg_values_supported: ["RS256"],
                }
              : {}),
            issuer,
            authorization_endpoint: `${issuer}/authorize`,
            token_endpoint: `${issuer}/token`,
            registration_endpoint: `${issuer}/register`,
            response_types_supported: ["code"],
            code_challenge_methods_supported: ["S256"],
            authorization_response_iss_parameter_supported: true,
          }),
        );
      if (request.url.includes("oauth-protected-resource"))
        return response.end(
          JSON.stringify({
            resource: `${issuer}/mcp`,
            authorization_servers: [oidc ? issuer : `${issuer}/wrong`],
          }),
        );
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = Buffer.concat(chunks).toString();
      if (request.url === "/mcp") {
        // The protected MCP endpoint: a challenge without the issued token, JSON-RPC with it.
        if (request.headers.authorization !== "Bearer new-token") {
          response.writeHead(401, {
            "www-authenticate": `Bearer resource_metadata="${issuer}/.well-known/oauth-protected-resource/mcp"`,
          });
          return response.end();
        }
        const message = JSON.parse(body);
        if (message.id === undefined) {
          response.statusCode = 202;
          return response.end();
        }
        return response.end(
          JSON.stringify({
            jsonrpc: "2.0",
            id: message.id,
            result:
              message.method === "initialize"
                ? {
                    protocolVersion: message.params.protocolVersion,
                    capabilities: {},
                    serverInfo: { name: "metadata", version: "1" },
                  }
                : {},
          }),
        );
      }
      if (request.url === "/register") {
        registration = JSON.parse(body);
        return response.end(JSON.stringify({ client_id: "registered", ...registration }));
      }
      if (request.url === "/token") {
        tokenCalls++;
        assert.equal(new URLSearchParams(body).get("code"), "accepted");
        return response.end(
          JSON.stringify({
            access_token: "new-token",
            token_type: "Bearer",
            scope: null,
            refresh_token: "",
            expires_in: null,
          }),
        );
      }
      response.statusCode = 404;
      response.end("{}");
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    issuer = `http://127.0.0.1:${server.address().port}`;
    t.after(
      () =>
        new Promise((resolve) => {
          server.closeAllConnections();
          server.close(resolve);
        }),
    );
    writeFileSync(
      file,
      JSON.stringify({
        id: "metadata",
        name: "Metadata",
        transport: "http",
        url: `${issuer}/mcp`,
        enabled: true,
        oauth: true,
        ...(oidc ? {} : { authServerMetadataUrl: `${issuer}/metadata` }),
        description: "Documents",
      }),
    );
    await api.mcpCommand(dir, ["add", file]);
    const write = process.stderr.write;
    process.stderr.write = function (chunk, ...args) {
      const match = String(chunk).match(/Open this URL to sign in:\n([^\n]+)/u);
      if (!match) return write.call(this, chunk, ...args);
      const authorization = new URL(match[1]);
      callbackCheck = (async () => {
        const callback = new URL(authorization.searchParams.get("redirect_uri"));
        callback.searchParams.set("state", authorization.searchParams.get("state"));
        callback.searchParams.set("code", "accepted");
        assert.equal(
          (await fetch(callback)).status,
          400,
          "advertised issuer support requires iss before token exchange",
        );
        assert.equal(tokenCalls, 0);
        callback.searchParams.set("iss", `${issuer}/wrong`);
        assert.equal((await fetch(callback)).status, 400);
        assert.equal(tokenCalls, 0);
        callback.searchParams.set("iss", issuer);
        assert.equal((await fetch(callback)).status, 200);
      })();
      return true;
    };
    try {
      assert.deepEqual(await api.mcpCommand(dir, ["login", "metadata"]), { signedIn: "metadata" });
      await callbackCheck;
    } finally {
      process.stderr.write = write;
    }
    assert.equal(tokenCalls, 1);
    assert.equal(
      registration.client_name,
      "Aiden Agent",
      "every MCP OAuth registration uses the catalog's client name",
    );
    assert.equal(requests.filter((path) => path === "/metadata").length, oidc ? 0 : 1);
    assert.equal(
      requests.some((path) => path.includes("openid-configuration")),
      oidc,
    );
    assert.ok(requests.every((path) => !path.includes("wrong")));
    const [listed] = await api.mcpCommand(dir, ["list"]);
    assert.equal(listed.authServerMetadataUrl, oidc ? undefined : `${issuer}/metadata`);
    assert.equal(listed.description, "Documents");
  });

/** A browser for the fake OAuth server: follows /authorize to the loopback callback without waiting for its page. */
function fakeBrowser() {
  const pages = [];
  return {
    pages,
    open(url) {
      pages.push(
        (async () => {
          const consent = await fetch(url, { redirect: "manual" });
          return (await fetch(consent.headers.get("location"))).text();
        })(),
      );
    },
  };
}

test("aiden mcp login registers a fresh client on a random loopback port, and stored tokens connect and refresh without registering", async (t) => {
  const dir = temporary(t),
    oauth = await api.startFakeOAuthServer({
      issueSecret: true,
      requireSecret: true,
      authMethods: ["client_secret_post"],
    });
  t.after(() => oauth.close());
  const server = {
    id: "remote",
    name: "Remote",
    transport: "http",
    url: oauth.serviceUrl,
    enabled: true,
    oauth: true,
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [server]);
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  // Never signed in: nothing reaches the server, not even an MCP request or discovery.
  await assert.rejects(pool.connection(server), /aiden mcp login remote/);
  assert.equal(oauth.seen.requests.length, 0);
  const browser = fakeBrowser();
  assert.deepEqual(await api.mcpLogin(dir, server, { openBrowser: browser.open }), {
    authorized: true,
  });
  assert.match(await browser.pages[0], /Connected/);
  assert.equal(oauth.seen.registrations.length, 1);
  const [redirect] = oauth.seen.registrations[0].redirect_uris;
  assert.match(redirect, /^http:\/\/127\.0\.0\.1:\d+\/callback$/u);
  assert.notEqual(
    new URL(redirect).port,
    "41390",
    "a dynamically registered CLI client uses a random loopback port",
  );
  // The sign-in is stored encrypted, never as plaintext tokens.
  assert.doesNotMatch(
    readFileSync(join(dir, "credentials", "insights.json"), "utf8"),
    /access-|refresh-|secret-/u,
  );
  assert.deepEqual(
    (await pool.inspectTools(server)).map((tool) => tool.name),
    ["echo"],
  );
  // An expired access token is refreshed with the stored confidential client, without a new registration.
  await pool.close();
  oauth.expireAccessTokens();
  const again = api.createCliMcpPool(dir);
  t.after(() => again.close());
  assert.deepEqual(
    (await again.inspectTools(server)).map((tool) => tool.name),
    ["echo"],
  );
  assert.equal(oauth.seen.registrations.length, 1);
  const refresh = oauth.seen.tokenRequests.filter((request) => request.grant === "refresh_token");
  assert.deepEqual(
    refresh.map(({ status, presentedSecret }) => ({ status, presentedSecret })),
    [{ status: 200, presentedSecret: true }],
  );
});

/** `aiden serve` and an `aiden mcp` command as separate processes: each lists one server's tools over its own pool. */
function mcpToolsInChildProcess(dir, server) {
  const script = `import * as api from ${JSON.stringify(pathToFileURL(join(pkg, "dist/parity-test-api.js")).href)};
const pool = api.createCliMcpPool(process.argv[1]);
try { process.stdout.write(JSON.stringify((await pool.inspectTools(JSON.parse(process.argv[2]))).map((tool) => tool.name))); }
finally { await pool.close(); }`;
  const child = spawn(
    process.execPath,
    ["--input-type=module", "-e", script, dir, JSON.stringify(server)],
    { stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, AIDEN_ANALYTICS: "0" } },
  );
  let stdout = "",
    stderr = "";
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  return new Promise((resolve, reject) => {
    child.on("error", reject);
    child.on("close", (code) =>
      code === 0
        ? resolve(JSON.parse(stdout))
        : reject(new Error(`child exited ${code}: ${stderr}`)),
    );
  });
}

test("two aiden processes holding the same expired MCP token renew it once and both connect", async (t) => {
  const dir = temporary(t),
    oauth = await api.startFakeOAuthServer();
  t.after(() => oauth.close());
  const server = {
    id: "remote",
    name: "Remote",
    transport: "http",
    url: oauth.serviceUrl,
    enabled: true,
    oauth: true,
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [server]);
  const browser = fakeBrowser();
  assert.deepEqual(await api.mcpLogin(dir, server, { openBrowser: browser.open }), {
    authorized: true,
  });
  await browser.pages[0];
  oauth.expireAccessTokens();
  const rejectedBefore = oauth.seen.unauthorized.length;
  // Hold the first renewal (the refresh token is already rotated) until both processes were turned away.
  oauth.control.beforeRefreshResponse = async () => {
    oauth.control.beforeRefreshResponse = undefined;
    const deadline = Date.now() + 20_000;
    while (oauth.seen.unauthorized.length < rejectedBefore + 2 && Date.now() < deadline)
      await new Promise((resolve) => setTimeout(resolve, 10));
  };
  const results = await Promise.all([
    mcpToolsInChildProcess(dir, server),
    mcpToolsInChildProcess(dir, server),
  ]);
  assert.equal(
    oauth.seen.unauthorized.length,
    rejectedBefore + 2,
    "both processes presented the expired token",
  );
  assert.deepEqual(results, [["echo"], ["echo"]]);
  const refresh = oauth.seen.tokenRequests.filter((request) => request.grant === "refresh_token");
  assert.deepEqual(
    refresh.map(({ status, error }) => [status, error ?? null]),
    [[200, null]],
    "one renewal; the waiting process used its tokens",
  );
  // The sign-in is intact: a third client connects on the stored tokens without renewing.
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  assert.deepEqual(
    (await pool.inspectTools(server)).map((tool) => tool.name),
    ["echo"],
  );
  assert.equal(
    oauth.seen.tokenRequests.filter((request) => request.grant === "refresh_token").length,
    1,
  );
});

test("a pre-registered OAuth client keeps its secret encrypted and signs in without registering", async (t) => {
  const dir = temporary(t),
    file = join(dir, "server.json");
  const oauth = await api.startFakeOAuthServer({
    registration: false,
    requireSecret: true,
    authMethods: ["client_secret_post"],
    preRegistered: { clientId: "registered-by-hand", clientSecret: "hand-secret-value" },
  });
  t.after(() => oauth.close());
  writeFileSync(
    file,
    JSON.stringify({
      id: "custom",
      name: "Custom",
      transport: "http",
      url: oauth.serviceUrl,
      enabled: true,
      oauth: true,
      oauthClientId: "registered-by-hand",
      oauthClientSecret: "hand-secret-value",
    }),
  );
  await api.mcpCommand(dir, ["add", file]);
  assert.doesNotMatch(
    readFileSync(join(dir, "aiden-mcp.json"), "utf8"),
    /hand-secret-value/u,
    "the client secret never lands in aiden-mcp.json",
  );
  const [listed] = await api.mcpCommand(dir, ["list"]);
  assert.equal(listed.oauthClientId, "registered-by-hand");
  assert.equal(
    listed.oauthClientSecret,
    undefined,
    "listing never prints the client secret, even as a marker",
  );
  assert.equal(listed.hasOAuthClientSecret, true);
  const [saved] = JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8"));
  // The provider must see the redirect URI the user registered: the fixed loopback, not a random port.
  assert.equal(api.cliMcpOAuthLoopback(saved).redirectUri, "http://127.0.0.1:41390/callback");
  assert.equal(
    api.cliMcpOAuthLoopback({ ...saved, oauthClientId: undefined, oauthClientSecret: undefined })
      .port,
    0,
  );
  assert.equal(
    api.cliMcpOAuthLoopback(
      { ...saved, oauthClientId: undefined, oauthClientSecret: undefined },
      "https://aiden.example/client.json",
    ).redirectUri,
    "http://127.0.0.1:41390/callback",
  );
  const browser = fakeBrowser();
  // Port 0 stands in for the fixed port so the test never collides with a running Aiden.
  await api.mcpLogin(dir, saved, {
    openBrowser: browser.open,
    loopback: { port: 0, redirectUri: "http://127.0.0.1/callback", timeoutMs: 30_000 },
  });
  await browser.pages[0];
  assert.equal(oauth.seen.registrations.length, 0);
  assert.deepEqual(
    oauth.seen.tokenRequests.map(({ grant, clientId, presentedSecret, status }) => ({
      grant,
      clientId,
      presentedSecret,
      status,
    })),
    [
      {
        grant: "authorization_code",
        clientId: "registered-by-hand",
        presentedSecret: true,
        status: 200,
      },
    ],
  );
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  assert.deepEqual(
    (await pool.inspectTools(saved)).map((tool) => tool.name),
    ["echo"],
  );
  // Removing the server deletes its stored secret and sign-in.
  await api.mcpCommand(dir, ["remove", "custom"]);
  await assert.rejects(
    api.mcpLogin(dir, saved, { openBrowser: browser.open }),
    /client secret .* is missing/u,
  );
});

test("a plaintext OAuth client secret in aiden-mcp.json is never listed or used", async (t) => {
  const dir = temporary(t);
  const server = {
    id: "edited",
    name: "Edited",
    transport: "http",
    url: "https://mcp.example.com/mcp",
    enabled: true,
    oauth: true,
    oauthClientId: "client",
    oauthClientSecret: "plaintext-secret",
  };
  api.atomicJson(join(dir, "aiden-mcp.json"), [server]);
  assert.doesNotMatch(JSON.stringify(await api.mcpCommand(dir, ["list"])), /plaintext-secret/u);
  await assert.rejects(
    api.mcpLogin(dir, server, {
      openBrowser() {
        throw new Error("must not open");
      },
    }),
    /plaintext oauthClientSecret .* aiden mcp add/u,
  );
  const pool = api.createCliMcpPool(dir);
  t.after(() => pool.close());
  await assert.rejects(pool.connection(server), /plaintext oauthClientSecret/u);
});

test("credential writes queue within a process and wait for another holder of the writer lease", async (t) => {
  const dir = temporary(t),
    credentials = api.insightCredentials(dir);
  // Concurrent writers in one process (two MCP servers refreshing at startup) all persist.
  await Promise.all(
    Array.from({ length: 6 }, (_, index) => credentials.write(`source-${index}`, `value-${index}`)),
  );
  for (let index = 0; index < 6; index++)
    assert.equal(await credentials.read(`source-${index}`), `value-${index}`);
  // A lease held elsewhere (another process) is waited for, not failed.
  const release = api.acquireLease(join(dir, "credentials", "insights-writer"));
  let written = false;
  const pending = credentials.write("late", "after-release").then(() => {
    written = true;
  });
  await new Promise((resolve) => setTimeout(resolve, 200));
  assert.equal(written, false);
  release();
  await pending;
  assert.equal(await credentials.read("late"), "after-release");
  // Read-modify-write sees the value under the lease.
  await Promise.all([
    credentials.update("counter", (value) => String(Number(value ?? 0) + 1)),
    credentials.update("counter", (value) => String(Number(value ?? 0) + 1)),
  ]);
  assert.equal(await credentials.read("counter"), "2");
});

test("MCP migration validates one snapshot and restores a native replacement without deleting it", (t) => {
  const dir = temporary(t),
    legacy = join(dir, "mcp.json");
  const servers = [
    { id: "old", name: "Old", enabled: false, transport: "stdio", command: "example" },
  ];
  const original = JSON.stringify(servers) + "\n";
  const native = { mcpServers: { native: { command: "native" } } };
  writeFileSync(legacy, original);
  assert.throws(
    () =>
      api.migrateAidenMcpConfig(dir, (server) => {
        api.validateMcpServer(server);
        api.atomicJson(legacy, native);
      }),
    /changed during migration/u,
  );
  assert.deepEqual(JSON.parse(readFileSync(legacy, "utf8")), native);
  assert.equal(readFileSync(join(dir, "mcp.pre-pi-1.json"), "utf8"), original);
  assert.deepEqual(JSON.parse(readFileSync(join(dir, "aiden-mcp.json"), "utf8")), servers);
});

test("MCP source claiming never removes a replacement published before or after the claim", (t) => {
  for (const replaceBefore of [true, false]) {
    const dir = temporary(t),
      legacy = join(dir, "mcp.json");
    const servers = [
      { id: "old", name: "Old", enabled: false, transport: "stdio", command: "example" },
    ];
    const native = { mcpServers: { live: { command: "keep-live" } } };
    const concurrent = { mcpServers: { newer: { command: "keep-newer" } } };
    api.atomicJson(legacy, servers);
    let claimed;
    const migrate = () =>
      api.migrateAidenMcpConfig(dir, api.validateMcpServer, (source, target) => {
        if (replaceBefore) api.atomicJson(source, native);
        renameSync(source, target);
        claimed = target;
        api.atomicJson(source, concurrent);
      });
    if (replaceBefore) assert.throws(migrate, /changed during migration/u);
    else migrate();
    assert.deepEqual(JSON.parse(readFileSync(legacy, "utf8")), concurrent);
    assert.deepEqual(JSON.parse(readFileSync(claimed, "utf8")), replaceBefore ? native : servers);
    assert.equal(statSync(dirname(claimed)).mode & 0o777, 0o700);
  }
});

test("MCP migration retains writes through a source descriptor opened before retirement", (t) => {
  const dir = temporary(t),
    legacy = join(dir, "mcp.json");
  api.atomicJson(legacy, [
    { id: "old", name: "Old", enabled: false, transport: "stdio", command: "example" },
  ]);
  const fd = openSync(legacy, "r+");
  try {
    api.migrateAidenMcpConfig(dir, api.validateMcpServer);
    const native = { mcpServers: { late: { command: "late-writer" } } };
    ftruncateSync(fd, 0);
    writeFileSync(fd, JSON.stringify(native));
    const recovery = readdirSync(dir).find((name) => name.startsWith(".mcp-migration-"));
    assert.deepEqual(JSON.parse(readFileSync(join(dir, recovery, "mcp.json"), "utf8")), native);
    assert.equal(existsSync(legacy), false);
  } finally {
    closeSync(fd);
  }
});

test("Azure config migration preserves deployments, API ids, preferences and current collisions", (t) => {
  const dir = temporary(t),
    project = join(dir, "project");
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "azure-openai-responses": {
        api: "azure-openai-responses",
        baseUrl: "https://deployment.example",
        models: [{ id: "deployment" }],
      },
      "custom:azure": { baseUrl: "https://custom.example" },
    },
  });
  api.atomicJson(join(dir, "settings.json"), {
    defaultProvider: "azure-openai-responses",
    modelThinkingLevels: { "azure-openai-responses/deployment": "high", "azure/deployment": "low" },
    enabledModels: ["azure-openai-responses/*"],
    compaction: {
      modelOverrides: { "azure-openai-responses/deployment": { contextWindow: 12345 } },
    },
  });
  api.atomicJson(join(project, ".aiden/settings.json"), {
    defaultProvider: "azure-openai-responses",
    theme: "dark",
  });
  api.migrateCliAzureConfig(dir, project);
  const models = JSON.parse(readFileSync(join(dir, "models.json"), "utf8"));
  assert.equal(models.providers.azure.api, "azure-openai-responses");
  assert.equal(models.providers.azure.baseUrl, "https://deployment.example");
  assert.equal(models.providers["custom:azure"].baseUrl, "https://custom.example");
  assert.equal(models.providers["azure-openai-responses"], undefined);
  const settings = JSON.parse(readFileSync(join(dir, "settings.json"), "utf8"));
  assert.equal(settings.defaultProvider, "azure");
  assert.deepEqual(settings.modelThinkingLevels, { "azure/deployment": "low" });
  assert.deepEqual(settings.enabledModels, ["azure/*"]);
  assert.deepEqual(settings.compaction.modelOverrides, {
    "azure/deployment": { contextWindow: 12345 },
  });
  assert.deepEqual(JSON.parse(readFileSync(join(project, ".aiden/settings.json"), "utf8")), {
    defaultProvider: "azure",
    theme: "dark",
  });
  api.migrateCliAzureConfig(dir, project);
  assert.deepEqual(JSON.parse(readFileSync(join(dir, "models.json"), "utf8")), models);
  const conflict = {
    providers: {
      azure: { baseUrl: "https://new.example" },
      "azure-openai-responses": { baseUrl: "https://old.example" },
    },
  };
  api.atomicJson(join(dir, "models.json"), conflict);
  assert.throws(() => api.migrateCliAzureConfig(dir, project), /different configuration/);
  assert.deepEqual(JSON.parse(readFileSync(join(dir, "models.json"), "utf8")), conflict);
});

test("CLI Azure credentials migrate from plaintext without losing a colliding credential", async (t) => {
  const file = join(temporary(t), "auth.json");
  api.atomicJson(file, {
    "azure-openai-responses": { type: "api_key", key: "old-secret" },
    azure: { type: "api_key", key: "new-secret" },
  });
  const store = api.createCliProviderCredentials(file);
  assert.deepEqual(await store.read("azure"), { type: "api_key", key: "new-secret" });
  const saved = readFileSync(file, "utf8");
  assert.equal(saved.includes("old-secret"), false);
  assert.equal(saved.includes("new-secret"), false);
  assert.ok(JSON.parse(saved).retiredAzureCredential);
  assert.deepEqual(await store.list(), [{ providerId: "azure", type: "api_key" }]);
  await store.delete("azure");
  assert.equal(await api.createCliProviderCredentials(file).read("azure"), undefined);
});

test("Azure endpoint migration cannot pair a legacy deployment with a different current credential", (t) => {
  const dir = temporary(t);
  const models = {
    providers: {
      "azure-openai-responses": {
        api: "azure-openai-responses",
        baseUrl: "https://old-deployment.example",
      },
    },
  };
  for (const auth of [
    {
      azure: { type: "api_key", key: "current" },
      "azure-openai-responses": { type: "api_key", key: "legacy" },
    },
    {
      version: 1,
      entries: {
        azure: { type: "api_key", ciphertext: "current" },
        "azure-openai-responses": { type: "api_key", ciphertext: "legacy" },
      },
    },
    {
      version: 1,
      entries: { azure: { type: "api_key", ciphertext: "current" } },
      retiredAzureCredential: { type: "api_key", ciphertext: "legacy" },
    },
  ]) {
    api.atomicJson(join(dir, "models.json"), models);
    api.atomicJson(join(dir, "auth.json"), auth);
    assert.throws(() => api.migrateCliAzureConfig(dir), /legacy endpoint/);
    assert.deepEqual(JSON.parse(readFileSync(join(dir, "models.json"), "utf8")), models);
    assert.deepEqual(JSON.parse(readFileSync(join(dir, "auth.json"), "utf8")), auth);
  }
});

function todoHarness(manager) {
  const harness = extension(api.createTodoInlineExtension());
  const context = { sessionManager: manager };
  return {
    ...harness,
    context,
    start: async (reason = "startup", ctx = context) =>
      harness.events.get("session_start")?.({ type: "session_start", reason }, ctx),
    call: async (args) => harness.tools.get("todo").execute("test-call", args),
    async persist(args) {
      const result = await harness.tools.get("todo").execute("test-call", args);
      const id = manager.appendMessage({
        role: "toolResult",
        toolCallId: "test-call",
        toolName: "todo",
        content: result.content,
        details: result.details,
        isError: false,
        timestamp: 1,
      });
      return { result, id };
    },
  };
}

test("CLI todo restores branch-local checkpoints after restart, compaction, switching and clearing", async (t) => {
  const manager = api.SessionManager.inMemory(temporary(t));
  const first = todoHarness(manager);
  await first.start();
  const one = await first.persist({ action: "create", subject: "First checkpoint" });
  await first.persist({ action: "create", subject: "Second checkpoint" });
  manager.appendCompaction("Earlier observations compressed", null, 10000);
  const resumed = todoHarness(manager);
  await resumed.start("resume");
  assert.deepEqual(
    (await resumed.call({ action: "list" })).details.tasks.map(({ subject }) => subject),
    ["First checkpoint", "Second checkpoint"],
  );
  const third = await resumed.persist({ action: "create", subject: "Third checkpoint" });
  assert.equal(third.result.details.tasks.at(-1).id, 3);
  manager.branch(one.id);
  await resumed.events.get("session_tree")(
    { type: "session_tree", newLeafId: one.id, oldLeafId: third.id },
    resumed.context,
  );
  assert.deepEqual(
    (await resumed.call({ action: "list" })).details.tasks.map(({ subject }) => subject),
    ["First checkpoint"],
  );
  await resumed.persist({ action: "clear" });
  await resumed.start("reload");
  assert.deepEqual((await resumed.call({ action: "list" })).details.tasks, []);
  const empty = api.SessionManager.inMemory(temporary(t));
  await resumed.start("new", { ...resumed.context, sessionManager: empty });
  const fresh = await resumed.call({ action: "create", subject: "New session only" });
  assert.deepEqual(
    fresh.details.tasks.map(({ id, subject }) => ({ id, subject })),
    [{ id: 1, subject: "New session only" }],
  );
  await resumed.start("resume");
  assert.deepEqual(
    (await resumed.call({ action: "list" })).details.tasks,
    [],
    "switching back must not retain the new session's task",
  );
});

test("CLI todo corrupt newest checkpoint fails closed and a later valid session recovers", async (t) => {
  const manager = api.SessionManager.inMemory(temporary(t));
  const harness = todoHarness(manager);
  await harness.start();
  await harness.persist({ action: "create", subject: "Must not fall back" });
  manager.appendMessage({
    role: "toolResult",
    toolCallId: "broken",
    toolName: "todo",
    content: [],
    details: { kind: "broken" },
    isError: false,
    timestamp: 2,
  });
  await harness.start("reload");
  await assert.rejects(harness.call({ action: "list" }), /unavailable/i);
  await assert.rejects(
    harness.call({ action: "create", subject: "Must not overwrite" }),
    /unavailable/i,
  );
  const empty = api.SessionManager.inMemory(temporary(t));
  await harness.start("new", { ...harness.context, sessionManager: empty });
  assert.deepEqual((await harness.call({ action: "list" })).details.tasks, []);
});

test("CLI todo ignores stale asynchronous restoration after a newer session starts", async (t) => {
  const manager = api.SessionManager.inMemory(temporary(t));
  const seed = todoHarness(manager);
  await seed.start();
  await seed.persist({ action: "create", subject: "Old session task" });
  const harness = todoHarness(manager);
  let release;
  const pending = new Promise((resolve) => {
    release = resolve;
  });
  const oldStart = harness.start("resume", {
    ...harness.context,
    sessionManager: { getBranch: () => pending },
  });
  await assert.rejects(
    harness.call({ action: "create", subject: "During restore" }),
    /unavailable/i,
  );
  const empty = api.SessionManager.inMemory(temporary(t));
  await harness.start("new", { ...harness.context, sessionManager: empty });
  await harness.call({ action: "create", subject: "Newer session task" });
  release(manager.getBranch());
  await oldStart;
  assert.deepEqual(
    (await harness.call({ action: "list" })).details.tasks.map(({ subject }) => subject),
    ["Newer session task"],
  );
  await harness.events.get("session_shutdown")(
    { type: "session_shutdown", reason: "quit" },
    harness.context,
  );
  await assert.rejects(harness.call({ action: "list" }), /unavailable/i);
});

test("real SDK binding initializes todo before tool use and restores it on a resumed session", async (t) => {
  const dir = temporary(t),
    manager = api.SessionManager.inMemory(dir);
  const model = {
    id: "offline",
    name: "Offline",
    provider: "offline-fixture",
    api: "openai-completions",
    baseUrl: "http://127.0.0.1:1",
    reasoning: false,
    input: ["text"],
    contextWindow: 32000,
    maxTokens: 4096,
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  };
  async function boot(reason) {
    const loader = new api.DefaultResourceLoader({
      cwd: dir,
      agentDir: dir,
      noExtensions: true,
      noSkills: true,
      noPromptTemplates: true,
      noThemes: true,
      extensionFactories: [api.createTodoInlineExtension()],
    });
    await loader.reload();
    const { session } = await api.createAgentSession({
      cwd: dir,
      agentDir: dir,
      model,
      resourceLoader: loader,
      sessionManager: manager,
      settingsManager: api.SettingsManager.inMemory({}),
      tools: ["todo"],
      sessionStartEvent: { type: "session_start", reason },
    });
    t.after(() => session.dispose());
    return { session, tool: session.agent.state.tools.find(({ name }) => name === "todo") };
  }
  const first = await boot("startup");
  await assert.rejects(first.tool.execute("before-bind", { action: "list" }), /unavailable/i);
  await first.session.bindExtensions({ mode: "rpc" });
  const result = await first.tool.execute("create", {
    action: "create",
    subject: "SDK checkpoint",
  });
  manager.appendMessage({
    role: "toolResult",
    toolCallId: "create",
    toolName: "todo",
    content: result.content,
    details: result.details,
    isError: false,
    timestamp: 1,
  });
  first.session.dispose();
  const resumed = await boot("resume");
  await resumed.session.bindExtensions({ mode: "rpc" });
  assert.deepEqual(
    (await resumed.tool.execute("list", { action: "list" })).details.tasks.map(
      ({ subject }) => subject,
    ),
    ["SDK checkpoint"],
  );
});

test("daemon initializes todo lifecycle before inference and recovers checkpoints on the next turn", async (t) => {
  const dir = temporary(t),
    requests = [];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    const index = requests.length;
    const operation =
      index === 1
        ? { action: "create", subject: "Daemon durable checkpoint" }
        : index === 3
          ? { action: "list" }
          : undefined;
    const delta = operation
      ? {
          role: "assistant",
          tool_calls: [
            {
              index: 0,
              id: `todo-${index}`,
              type: "function",
              function: { name: "todo", arguments: JSON.stringify(operation) },
            },
          ],
        }
      : { role: "assistant", content: "Done" };
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "todo", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "todo", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: operation ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const workspace = await api.workspaceCommand(dir, ["add", dir]);
  await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
  const daemon = api.createDaemonChats(dir);
  t.after(() => daemon.stop());
  await daemon.chatStore.create({
    id: "todo-daemon",
    title: "Todo lifecycle",
    workspaceId: workspace.id,
  });
  const events = [],
    owner = {
      id: 0,
      documentId: "todo-owner",
      isDestroyed: () => false,
      onInvalidated: () => () => {},
      send: (channel, value) => events.push({ channel, value }),
    };
  for (const content of ["Track work", "Recover work"]) {
    const admission = daemon.llmClient.beginChatTurn("todo-daemon", "stream", owner.documentId);
    assert.ok(admission);
    try {
      await daemon.chatStore.appendMessage("todo-daemon", { role: "user", content });
      admission.settleAsyncWork();
      await daemon.llmClient.start(
        "stream",
        {
          chatId: "todo-daemon",
          workspaceId: workspace.id,
          providerId: "cli-test",
          model: "test",
          messages: [{ role: "user", content }],
        },
        owner,
        { usageSource: "chat" },
      );
      await daemon.llmClient.waitForChatIdle("todo-daemon");
    } finally {
      admission.release();
    }
  }
  assert.equal(requests.length, 4, JSON.stringify(events));
  const toolObservations = requests
    .filter((_, index) => index === 1 || index === 3)
    .map((request) => request.messages.filter(({ role }) => role === "tool").at(-1));
  for (const observation of toolObservations)
    assert.ok(
      JSON.stringify(observation).includes("Daemon durable checkpoint"),
      JSON.stringify(observation),
    );
  assert.equal(events.filter(({ channel }) => channel === "chat:error").length, 0);
});

test("daemon releases sessions and authority when extension binding fails or is revoked", async (t) => {
  const root = temporary(t);
  const model = {
    id: "test",
    name: "Test",
    provider: "cli-test",
    api: "openai-completions",
    baseUrl: "http://127.0.0.1:1",
    reasoning: false,
    input: ["text"],
    contextWindow: 32000,
    maxTokens: 4096,
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  };
  const loader = new api.DefaultResourceLoader({
    cwd: root,
    agentDir: root,
    noExtensions: true,
    noSkills: true,
    noPromptTemplates: true,
    noThemes: true,
  });
  await loader.reload();
  const { session: seed } = await api.createAgentSession({
    cwd: root,
    agentDir: root,
    model,
    resourceLoader: loader,
    sessionManager: api.SessionManager.inMemory(root),
    settingsManager: api.SettingsManager.inMemory({}),
    tools: [],
  });
  const prototype = Object.getPrototypeOf(seed),
    originalBind = prototype.bindExtensions;
  seed.dispose();
  let requests = 0;
  const server = createServer((_request, response) => {
    requests++;
    response.writeHead(500);
    response.end("Inference must not start after authority loss");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    prototype.bindExtensions = originalBind;
    server.closeAllConnections();
    server.close();
  });

  for (const mode of ["bind-reject", "owner-invalidated", "workspace-removed"]) {
    const dir = join(root, mode);
    api.atomicJson(join(dir, "models.json"), {
      providers: {
        "cli-test": {
          api: "openai-completions",
          baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
          apiKey: "test-only",
          models: [model],
        },
      },
    });
    const workspace = await api.workspaceCommand(dir, ["add", dir]);
    await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
    const daemon = api.createDaemonChats(dir);
    await daemon.chatStore.create({
      id: "binding-fault",
      title: "Binding fault",
      workspaceId: workspace.id,
    });
    let destroyed = false,
      invalidate,
      shutdowns = 0,
      disposals = 0,
      binds = 0;
    const events = [],
      owner = {
        id: 0,
        documentId: "binding-owner",
        isDestroyed: () => destroyed,
        onInvalidated: (callback) => {
          invalidate = callback;
          return () => {};
        },
        send: (channel, value) => events.push({ channel, value }),
      };
    prototype.bindExtensions = async function (...args) {
      binds++;
      const emit = this.extensionRunner.emit.bind(this.extensionRunner);
      this.extensionRunner.emit = async (event) => {
        if (event.type === "session_shutdown") shutdowns++;
        return emit(event);
      };
      const dispose = this.dispose.bind(this);
      this.dispose = () => {
        disposals++;
        return dispose();
      };
      // Exercise the real SDK session_start and todo restore before injecting a
      // failure at the newly awaited boundary, rather than mocking startup away.
      await originalBind.apply(this, args);
      if (mode === "bind-reject") throw new Error("Injected extension binding failure");
      if (mode === "owner-invalidated") {
        destroyed = true;
        invalidate();
      }
      if (mode === "workspace-removed") await api.workspaceStore(dir).save([]);
    };
    const before = requests,
      admission = daemon.llmClient.beginChatTurn("binding-fault", mode, owner.documentId);
    assert.ok(admission);
    try {
      await daemon.chatStore.appendMessage("binding-fault", {
        role: "user",
        content: "Must not reach inference",
      });
      admission.settleAsyncWork();
      await daemon.llmClient.start(
        mode,
        {
          chatId: "binding-fault",
          workspaceId: workspace.id,
          providerId: "cli-test",
          model: "test",
          messages: [{ role: "user", content: "Must not reach inference" }],
        },
        owner,
        { usageSource: "chat" },
      );
      await daemon.llmClient.waitForChatIdle("binding-fault");
      assert.equal(binds, 1, mode);
      assert.equal(requests, before, `${mode}: no inference after failure or revocation`);
      assert.equal(shutdowns, 1, `${mode}: extensions release resources`);
      assert.equal(disposals, 1, `${mode}: SDK session is disposed`);
      const release = api.acquireLease(daemon.sessionPath("binding-fault"));
      release();
      const next = daemon.llmClient.beginChatTurn("binding-fault", "next", "next-owner");
      assert.ok(next, `${mode}: failed startup must not strand chat admission`);
      next.settleAsyncWork();
      next.release();
      assert.equal(
        events.filter(({ channel }) => channel === "chat:error").length,
        destroyed ? 0 : 1,
        mode,
      );
    } finally {
      prototype.bindExtensions = originalBind;
      admission.release();
      await daemon.stop();
    }
  }
});

test("CLI Bot spending stays with the runner, persists limits and refuses unreadable state", async (t) => {
  const dir = temporary(t);
  api.atomicJson(join(dir, "aiden.json"), { spendingLimits: { botMonthUsd: 1 } });
  const spend = api.createCliBotSpending(dir);
  const paid = {
    local: false,
    provider: { id: "api" },
    models: { checkAuth: async () => ({ type: "api_key" }) },
  };
  spend.register("runner", paid);
  await spend.record("runner", ["person-send"], { usage: { cost: { total: 0.75 } } });
  await spend.record("runner", ["bot:peer:1:10000000-0000-4000-8000-000000000001"], {
    usage: { cost: { total: 0.5 } },
  });
  const saved = JSON.parse(readFileSync(join(dir, "spending.json")));
  assert.equal(saved.bots.runner.spentUsd, 1.25);
  assert.equal(saved.bots.peer, undefined);
  assert.match(
    await api.createCliBotSpending(dir).refusal("runner", "Runner"),
    /Runner reached its \$1.00 spending limit/u,
  );
  assert.equal(await spend.refusal("peer"), undefined);
  spend.register("signed-in", {
    local: false,
    provider: { id: "signed-in" },
    models: { checkAuth: async () => ({ type: "oauth" }) },
  });
  await spend.record("signed-in", [undefined], { usage: { cost: { total: 2 } } });
  assert.equal(JSON.parse(readFileSync(join(dir, "spending.json"))).bots["signed-in"], undefined);
  writeFileSync(join(dir, "spending.json"), "broken");
  await assert.rejects(spend.refusal("runner"), /Cannot read/u);
  assert.equal(readFileSync(join(dir, "spending.json"), "utf8"), "broken");
});

test("durable CLI Bots can message each other", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-messaging-")),
    daemon = api.createDaemonChats(dir),
    requests = [];
  let preparingReply = false,
    unrelatedAvailabilityReads = 0;
  const original = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (original === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = original;
  });
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    requests.push(parsed);
    const last = parsed.messages.at(-1),
      content = JSON.stringify(last.content);
    // A reply turn is past the Bot-message chain limit: it still declares
    // message_bot (one tool list for every turn). Its call is refused per
    // turn; bot-tool-policy and bot-extension tests cover that refusal.
    const call =
      last.role === "user" && content.includes("Ask Beta for Ping")
        ? { id: "message-beta", name: "message_bot", arguments: { bot: "Beta", message: "Ping" } }
        : undefined;
    const text = content.includes("<bot_message")
      ? "Pong"
      : content.includes("<bot_reply")
        ? "Beta says Pong"
        : "Sent";
    if (content.includes("<bot_message")) preparingReply = true;
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "messaging", object: "chat.completion.chunk", choices: [{ index: 0, delta: call ? { role: "assistant", tool_calls: [{ index: 0, id: call.id, type: "function", function: { name: call.name, arguments: JSON.stringify(call.arguments) } }] } : { role: "assistant", content: text }, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "messaging", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: call ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  let host = await api.createCliBots(dir, daemon);
  t.after(async () => {
    await host.stop();
    await daemon.stop();
  });
  daemon.setBots(host);
  const audienceId = "cli:local",
    notice = await host.application.noticeStatus(audienceId);
  await host.application.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const bots = [];
  for (const name of ["Alpha", "Beta", "Gamma"]) {
    const catalog = await host.application.capabilityCatalog(audienceId),
      provider = catalog.providers.find((item) => item.label === "cli-test");
    bots.push(
      await host.application.createBot({
        audienceId,
        bot: {
          name,
          instructions: "Reply briefly",
          avatar: { version: 1, shape: "wisp", color: "lilac" },
        },
        access: {
          accessMode: "custom",
          catalogRevision: catalog.revision,
          custom: {
            providerId: provider.id,
            modelId: provider.models[0].id,
            fileScopeIds: [],
            shellEnabled: false,
            connectionIds: [],
            skillIds: [],
            otherCapabilityIds: [],
          },
        },
      }),
    );
  }
  await host.command(["enable-durable"]);
  await host.stop();
  host = await api.createCliBots(dir, daemon);
  daemon.setBots(host);
  const readModelAuthority = host.capabilities.getBotModelAuthority.bind(host.capabilities);
  host.capabilities.getBotModelAuthority = async (botId) => {
    if (preparingReply && botId === bots[2].id) unrelatedAvailabilityReads++;
    return readModelAuthority(botId);
  };
  const firstTurnAt = Date.now();
  const sent = await host.durable.runtime.send(bots[0].id, {
    text: "Ask Beta for Ping",
    requestId: "ask-beta",
  });
  assert.equal(
    (
      await host.durable.runtime.awaitReply(
        bots[0].id,
        sent.submissionId,
        AbortSignal.timeout(20_000),
      )
    ).kind,
    "completed",
  );
  const entries = async (id) =>
    api.projectBotTranscript(
      (await (await host.durable.runtime.conversation(id)).context(api.BACKGROUND_CONTEXT)).entries,
    );
  const deadline = Date.now() + 10_000;
  while (
    !(await entries(bots[0].id)).some(
      (entry) => entry.type === "assistant" && entry.text === "Beta says Pong",
    )
  ) {
    if (Date.now() > deadline)
      assert.fail(
        `Bot reply did not arrive: ${JSON.stringify({ entries: await entries(bots[0].id), state: await host.durable.runtime.state(bots[0].id), requests: requests.map((request) => request.messages.at(-1)), ledger: JSON.parse(readFileSync(join(dir, "bots/bot-messages.json"))) })}`,
      );
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  preparingReply = false;
  assert.equal(
    unrelatedAvailabilityReads,
    0,
    "reply preparation must not inspect an unrelated Bot's availability",
  );
  const incoming = (await entries(bots[1].id)).find((entry) => entry.type === "bot_message");
  assert.equal(incoming.text, "Ping");
  assert.equal(incoming.botId, bots[0].id);
  const reply = (await entries(bots[0].id)).find(
    (entry) => entry.type === "bot_message" && entry.kind === "reply",
  );
  assert.equal(reply.text, "Pong");
  assert.ok(requests[0].tools.some((tool) => tool.function.name === "message_bot"));
  const toolNames = (request) => request.tools.map((tool) => tool.function.name);
  const replyRequest = requests.find((request) =>
    JSON.stringify(request.messages.at(-1).content).includes("<bot_reply"),
  );
  assert.deepEqual(
    toolNames(replyRequest),
    toolNames(requests[0]),
    "the reply turn declares the same tools as the person's turn",
  );
  const offeredNames = new Set(
    requests.flatMap((request) => request.tools.map((tool) => tool.function.name)),
  );
  assert.equal(offeredNames.has("request_access"), false, "CLI has no temporary-access cards");
  assert.equal(offeredNames.has("propose_plan"), false, "CLI does not host plan approvals");
  assert.equal(offeredNames.has("plan_step"), false, "CLI does not install plan tools");
  assert.equal(statSync(join(dir, "bots/bot-messages.json")).mode & 0o777, 0o600);

  // Once accepted, an absent identity must fail before opening its session.
  // Keep list() unchanged so the full posting roster still sees both Bots.
  const absentId = "10000000-0000-4000-8000-000000000008";
  const accepted = await host.durable.messages.post({
    fromBotId: bots[0].id,
    target: bots[1].id,
    message: "Ping",
    deliveryId: absentId,
    runRequestIds: [undefined],
  });
  assert.equal(accepted.status, "sent");
  const getBot = host.botStore.get;
  const state = host.durable.runtime.state;
  const beforeAbsent = requests.length;
  let absentSessionReads = 0;
  host.botStore.get = async (id) => (id === bots[1].id ? null : getBot(id));
  host.durable.runtime.state = async (id) => {
    if (id === bots[1].id) absentSessionReads++;
    return state(id);
  };
  try {
    const missingDeadline = Date.now() + 10_000;
    const missingRow = () =>
      JSON.parse(readFileSync(join(dir, "bots/bot-messages.json"))).rows.find(
        (row) => row.id === absentId,
      );
    while (missingRow()?.status !== "failed") {
      if (Date.now() > missingDeadline)
        assert.fail("Missing Bot identity did not settle its accepted delivery");
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    assert.equal(
      absentSessionReads,
      0,
      "the real CLI existence port refuses an absent Bot before session inspection",
    );
    assert.equal(requests.length, beforeAbsent, "no model call starts for the absent identity");
  } finally {
    host.botStore.get = getBot;
    host.durable.runtime.state = state;
  }

  // Exercise the actual CLI HTTPS adapter, including an older paired device.
  const scheduler = api.createCliScheduler(dir);
  const remote = await api.createCliRemote(dir, daemon, scheduler, {
    bots: host,
    discovery: { async start() {}, stop() {} },
  });
  t.after(async () => {
    await remote.stop();
    await scheduler.service.stopAndSettle();
    rmSync(dir, { recursive: true, force: true });
  });
  await remote.start();
  const { lanPort } = await remote.service.status(),
    ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
  const modern = await remote.state.issueDevice({
    name: "Messaging phone",
    type: "iphone",
    clientVersion: "test",
    capabilities: ["server:read", "chat:read", "bot:read", "bot:write", "bot:messaging"],
    acceptsBotCapabilities: true,
  });
  const older = await remote.state.issueDevice({
    name: "Older phone",
    type: "iphone",
    clientVersion: "test",
    capabilities: ["server:read", "chat:read", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });
  const request = (device, path, method = "GET", body, headers = {}) =>
    new Promise((resolve, reject) => {
      const req = httpsRequest(
        {
          hostname: "127.0.0.1",
          port: lanPort,
          ca,
          path: `/api/aiden/v1${path}`,
          method,
          headers: {
            authorization: `Bearer ${device.credential}`,
            "aiden-protocol-version": "1",
            ...(body ? { "content-type": "application/json" } : {}),
            ...headers,
          },
        },
        (response) => {
          let data = "";
          response.on("data", (chunk) => {
            data += chunk;
          });
          response.on("end", () =>
            resolve({ status: response.statusCode, data: JSON.parse(data) }),
          );
        },
      );
      req.setTimeout(15_000, () => req.destroy(new Error(`Messaging request timed out: ${path}`)));
      req.on("error", reject);
      req.end(body ? JSON.stringify(body) : undefined);
    });
  const capabilities = await request(modern, "/server");
  assert.equal(capabilities.status, 200);
  assert.equal(
    capabilities.data.serverCapabilities.includes("bot:allowed"),
    false,
    "CLI never advertises desktop remembered approvals",
  );
  assert.equal(
    (await request(modern, `/bots/${bots[0].id}/allowed`)).status,
    404,
    "CLI supplies no remembered-approval endpoint",
  );
  // Revision 68: this server says which Bots wait on the person, only to a device that asked.
  assert.ok(
    capabilities.data.serverCapabilities.includes("bot:needs-you"),
    "the server offers bot:needs-you",
  );
  const askedNeedsYou = await request(modern, "/device/capabilities", "POST", {
    accepts: ["bot:needs-you"],
  });
  assert.equal(askedNeedsYou.status, 200, JSON.stringify(askedNeedsYou));
  const pendingApprovals = host.durable.approvals.pending;
  host.durable.approvals.pending = (id) => (id === bots[0].id ? [{ botId: id }] : []);
  try {
    const waiting = await request(modern, "/bots");
    assert.deepEqual(
      waiting.data.bots.filter((row) => row.needsYou).map((row) => row.id),
      [bots[0].id],
    );
    assert.equal(
      (await request(older, "/bots")).data.bots.some((row) => "needsYou" in row),
      false,
      "a device that didn't ask never sees the key",
    );
  } finally {
    host.durable.approvals.pending = pendingApprovals;
  }
  // Revision 71: the server names itself, offers Bot recency and memory text, and has no keep-awake,
  // workspace pages or spend by Bot (it keeps no spending ledger).
  assert.equal(capabilities.data.host.kind, "server");
  assert.ok(["darwin", "linux", "other"].includes(capabilities.data.host.platform));
  for (const optIn of ["bot:last-active", "bot:memory-text"]) {
    assert.ok(capabilities.data.serverCapabilities.includes(optIn), `the server offers ${optIn}`);
  }
  assert.equal(
    (await request(modern, "/device/capabilities", "POST", { accepts: ["bot:last-active"] }))
      .status,
    200,
  );
  const recent = await request(modern, "/bots");
  assert.equal(recent.status, 200);
  for (const row of recent.data.bots) {
    if (row.lastActiveAt !== undefined)
      assert.ok(Number.isFinite(Date.parse(row.lastActiveAt)), row.lastActiveAt);
  }
  // Alpha asked Beta for Ping and Beta answered: both rows carry when that was,
  // and neither carries a turn ending, since both turns completed.
  for (const bot of [bots[0], bots[1]]) {
    const row = recent.data.bots.find((item) => item.id === bot.id);
    assert.ok(
      row?.lastActiveAt,
      `${bot.name} reports when it was last active: ${JSON.stringify(row)}`,
    );
    const activeAt = Date.parse(row.lastActiveAt);
    assert.ok(
      activeAt >= firstTurnAt - 1_000 && activeAt <= Date.now(),
      `${bot.name}'s recency is its turn, not another time: ${row.lastActiveAt}`,
    );
    assert.equal("lastTurnEnd" in row, false, `${bot.name}'s last turn completed`);
  }
  assert.equal(
    (await request(older, "/bots")).data.bots.some(
      (row) => "lastActiveAt" in row || "lastTurnEnd" in row,
    ),
    false,
    "a device that didn't ask never sees recency",
  );
  assert.equal((await request(modern, "/spending/bots?period=current")).status, 404);
  const settingsPhone = await remote.state.issueDevice({
    name: "Settings phone",
    type: "iphone",
    clientVersion: "test",
    capabilities: ["server:read", "schedule:read", "workspace:read"],
    acceptsBotCapabilities: true,
  });
  assert.equal((await request(settingsPhone, "/server/keep-awake")).status, 404);
  assert.equal((await request(settingsPhone, "/workspaces/workspace-1/artifacts")).status, 404);
  assert.equal(
    (await request(settingsPhone, "/workspaces/workspace-1/artifacts/artifact_1/document")).status,
    404,
  );
  const list = await request(modern, "/bots");
  assert.equal(list.status, 200);
  assert.deepEqual(list.data.messaging, { enabled: true });
  assert.equal((await request(older, "/bots")).data.messaging, undefined);
  const detail = await request(modern, `/bots/${bots[0].id}`);
  assert.deepEqual(detail.data.botMessaging, { receive: true, send: true });
  assert.equal((await request(older, `/bots/${bots[0].id}`)).data.botMessaging, undefined);
  assert.equal((await request(older, "/bots/messaging", "PUT", { enabled: false })).status, 403);
  assert.equal((await request(modern, "/bots/messaging", "PUT", { enabled: "false" })).status, 400);
  assert.deepEqual((await request(modern, "/bots/messaging", "PUT", { enabled: false })).data, {
    enabled: false,
  });
  assert.equal(JSON.parse(readFileSync(join(dir, "aiden.json"))).botMessaging, false);
  const post = (deliveryId) =>
    host.durable.messages.post({
      fromBotId: bots[0].id,
      target: bots[1].id,
      message: "Ping",
      deliveryId,
      runRequestIds: [undefined],
    });
  assert.equal((await post("10000000-0000-4000-8000-000000000001")).code, "switched_off");
  assert.deepEqual((await request(modern, "/bots/messaging", "PUT", { enabled: true })).data, {
    enabled: true,
  });
  assert.equal(
    Object.hasOwn(JSON.parse(readFileSync(join(dir, "aiden.json"))), "botMessaging"),
    false,
  );
  const patched = await request(
    modern,
    `/bots/${bots[0].id}`,
    "PATCH",
    { botMessaging: { send: false } },
    { "if-match": detail.data.revision },
  );
  assert.equal(patched.status, 200, JSON.stringify(patched));
  assert.deepEqual(patched.data.botMessaging, { receive: true, send: false });
  assert.equal((await post("10000000-0000-4000-8000-000000000002")).code, "switched_off");
  const restored = await request(
    modern,
    `/bots/${bots[0].id}`,
    "PATCH",
    { botMessaging: { send: true } },
    { "if-match": patched.data.revision },
  );
  assert.equal(restored.status, 200, JSON.stringify(restored));
  assert.equal(
    (await host.botStore.get(bots[0].id)).messagesOtherBots,
    undefined,
    "on is represented by absence",
  );

  const receiveDetail = await request(modern, `/bots/${bots[1].id}`);
  const receiveOff = await request(
    modern,
    `/bots/${bots[1].id}`,
    "PATCH",
    { botMessaging: { receive: false } },
    { "if-match": receiveDetail.data.revision },
  );
  assert.equal(receiveOff.status, 200, JSON.stringify(receiveOff));
  assert.deepEqual(receiveOff.data.botMessaging, { receive: false, send: true });
  assert.equal((await post("10000000-0000-4000-8000-000000000003")).code, "switched_off");
  const receiveOn = await request(
    modern,
    `/bots/${bots[1].id}`,
    "PATCH",
    { botMessaging: { receive: true } },
    { "if-match": receiveOff.data.revision },
  );
  assert.equal(receiveOn.status, 200, JSON.stringify(receiveOn));
  const beforeChecks = requests.length;
  await host.command(["pause", bots[1].id]);
  assert.equal((await post("10000000-0000-4000-8000-000000000004")).code, "bot_paused");
  await host.command(["unpause", bots[1].id]);
  api.atomicJson(join(dir, "aiden.json"), { spendingLimits: { botMonthUsd: 1 } });
  const spending = api.createCliBotSpending(dir);
  spending.register(bots[1].id, {
    local: false,
    provider: { id: "cli-test" },
    models: { checkAuth: async () => ({ type: "api_key" }) },
  });
  await spending.record(bots[1].id, [undefined], { usage: { cost: { total: 1.25 } } });
  assert.equal((await post("10000000-0000-4000-8000-000000000005")).code, "spending_limit");
  writeFileSync(join(dir, "spending.json"), "broken");
  assert.equal((await post("10000000-0000-4000-8000-000000000006")).code, "unavailable");
  assert.equal(readFileSync(join(dir, "spending.json"), "utf8"), "broken");
  rmSync(join(dir, "spending.json"));
  // A reply turn is past the chain limit: posting from it is refused outright.
  const replyHop = await host.durable.messages.post({
    fromBotId: bots[0].id,
    target: bots[1].id,
    message: "Ping",
    deliveryId: "10000000-0000-4000-8000-000000000007",
    runRequestIds: [`botreply:${absentId}`],
  });
  assert.equal(replyHop.code, "chain_too_deep", "a reply turn cannot start another Bot message");
  assert.equal(
    requests.length,
    beforeChecks,
    "switches, availability, spending and chain checks never invoke a provider",
  );

  // Public CLI approval output must omit the host's private run and input provenance.
  const pending = host.durable.approvals.requestOutcome({
    botId: bots[0].id,
    waitId: "private-approval",
    toolCallId: "private-tool",
    toolName: "test",
    summary: "Allow test?",
    signal: undefined,
    owner: {
      runId: "private-run",
      inputs: [{ submissionId: "private-submission", requestId: "private-input" }],
    },
  });
  assert.deepEqual(await host.command(["approvals", bots[0].id]), [
    {
      botId: bots[0].id,
      waitId: "private-approval",
      toolCallId: "private-tool",
      toolName: "test",
      summary: "Allow test?",
    },
  ]);
  host.durable.approvals.decide("private-approval", "deny");
  await pending;

  await host.durable.runtime.deleteBot(bots[1].id);
  assert.equal(await host.botStore.get(bots[1].id), null);
  assert.ok(readdirSync(join(dir, "bots/.bot-messages.json.pending-purges")).length > 0);
  assert.equal((await post("10000000-0000-4000-8000-000000000007")).code, "unknown_bot");
});

test("durable CLI Bot migration preserves history, dedupes across restart, and fences revoked access", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir);
  const oldEntry = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (oldEntry === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = oldEntry;
  });
  let calls = 0,
    hold = false,
    gate = null,
    scriptResult,
    scriptTools;
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    if (gate) await gate.promise;
    const parsed = JSON.parse(body);
    const write =
      JSON.stringify(parsed.messages).includes("Write durable file") &&
      !parsed.messages.some((message) => message.role === "tool");
    const last = parsed.messages.at(-1);
    const script =
      last.role === "user" && JSON.stringify(last.content).includes("Script durable file");
    if (script) scriptTools = parsed.tools.map((tool) => tool.function.name);
    if (last.role === "tool" && last.tool_call_id === "durable-script")
      scriptResult = JSON.stringify(last.content);
    const call = write
      ? {
          id: "durable-write",
          name: "write_file",
          arguments: { path: "durable.txt", content: "Written by the durable Bot" },
        }
      : script
        ? {
            id: "durable-script",
            name: "codemode",
            arguments: { code: 'text(await tools.read_file({ path: "durable.txt" }))' },
          }
        : undefined;
    calls++;
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "durable", object: "chat.completion.chunk", choices: [{ index: 0, delta: call ? { role: "assistant", tool_calls: [{ index: 0, id: call.id, type: "function", function: { name: call.name, arguments: JSON.stringify(call.arguments) } }] } : { role: "assistant", content: "Durable answer" }, finish_reason: null }] })}\n\n`,
    );
    if (hold) return;
    response.write(
      `data: ${JSON.stringify({ id: "durable", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: call ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  let host = await api.createCliBots(dir, daemon);
  t.after(async () => {
    await host.stop();
    await daemon.stop();
  });
  daemon.setBots(host);
  assert.equal(host.durable, undefined);
  const audienceId = "cli:local",
    notice = await host.application.noticeStatus(audienceId);
  await host.application.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await host.application.capabilityCatalog(audienceId),
    provider = catalog.providers.find((item) => item.label === "cli-test");
  const bot = await host.application.createBot({
    audienceId,
    bot: {
      name: "Durable helper",
      instructions: "Reply briefly",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: provider.id,
        modelId: provider.models[0].id,
        fileScopeIds: catalog.fileScopes
          .filter((item) => item.kind === "bot_home")
          .map((item) => item.id),
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  const legacy = await host.application.createChat({
    audienceId,
    botId: bot.id,
    providerId: "cli-test",
    model: "test",
  });
  await daemon.chatStore.appendMessage(legacy.id, {
    role: "user",
    content: "Keep this legacy history",
  });
  mkdirSync(dirname(daemon.sessionPath(legacy.id)), { recursive: true });
  writeFileSync(daemon.sessionPath(legacy.id), "legacy journal bytes\n");
  const grantBefore = await host.application.getBotAccess(bot.id);
  const migrated = await host.command(["enable-durable"]);
  assert.equal(calls, 0, "migration never invokes a provider");
  assert.equal(migrated.legacyChatsPreserved, 1);
  assert.equal(statSync(join(migrated.backup, "legacy-chats.json")).mode & 0o777, 0o600);
  assert.equal(
    JSON.parse(readFileSync(join(migrated.backup, "legacy-chats.json"))).chats[0].journal,
    "legacy journal bytes\n",
  );
  assert.equal(
    (await daemon.chatStore.get(legacy.id)).messages[0].content,
    "Keep this legacy history",
  );
  assert.throws(() => host.assertLegacyChatAllowed(), /durable sessions/);
  await host.stop();
  host = await api.createCliBots(dir, daemon);
  daemon.setBots(host);
  assert.deepEqual(await host.application.getBotAccess(bot.id), grantBefore);
  const forgedSend = join(dir, "forged-send.json");
  api.atomicJson(forgedSend, { text: "Send it", requestId: "routine:task:123" });
  await assert.rejects(host.command(["send", bot.id, forgedSend]), /request id/);
  api.atomicJson(forgedSend, { text: "Send it", requestId: "user-key", label: "Daily" });
  await assert.rejects(host.command(["send", bot.id, forgedSend]), /fields/);
  const markerPath = join(dir, api.CLI_DURABLE_BOT_MARKER);
  renameSync(markerPath, `${markerPath}.held`);
  try {
    assert.throws(
      () => host.assertLegacyChatAllowed(),
      /durable sessions/,
      "an active durable host never falls back when its marker disappears",
    );
  } finally {
    renameSync(`${markerPath}.held`, markerPath);
  }

  const scheduler = api.createCliScheduler(dir);
  host.setScheduler(scheduler);
  const ledger = new api.AidenIdempotencyLedger();
  const remoteBots = api.createCliRemoteBots(
    dir,
    "test-instance",
    host,
    daemon,
    {},
    ledger,
    async () => {},
  );
  assert.equal(remoteBots.botSessions.supportsRoutines, true);
  assert.equal(remoteBots.botSessions.supportsPresets, true);
  assert.equal(remoteBots.botSessions.supportsMemory, true);
  assert.equal(remoteBots.botSessions.supportsProactive, true);
  assert.equal(remoteBots.botSessions.supportsAttachments, false);
  assert.equal(remoteBots.botSessions.supportsActivity, false);
  await remoteBots.botSessions.close();
  remoteBots.signals.close();
  const routine = await host.routines.create({
    botId: bot.id,
    name: "Read update",
    prompt: "Give a brief update",
    schedule: { kind: "daily", time: "12:00" },
    timezone: "UTC",
  });
  const routineRun = await scheduler.service.runNow(routine.id, { runId: "stable-routine-fire" });
  assert.equal(routineRun.result, "success");
  const duplicateRun = await scheduler.service.runNow(routine.id, { runId: "stable-routine-fire" });
  assert.equal(duplicateRun.result, "skipped");
  assert.equal(duplicateRun.reason, "duplicate");
  await host.routines.delete({ botId: bot.id, id: routine.id });

  const imageData =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aX1sAAAAASUVORK5CYII=";
  const sent = await host.durable.runtime.send(bot.id, {
    text: "Hello",
    requestId: "migration-first",
    attachments: [{ type: "image", mimeType: "image/png", data: imageData }],
  });
  assert.deepEqual(
    await host.durable.runtime.awaitReply(bot.id, sent.submissionId, new AbortController().signal),
    { kind: "completed", text: "Durable answer" },
  );
  // A paired desktop's Bot row and a phone's Bots list read what this server's own Bot did, as from a Mac.
  const { signals, botSessions } = api.createCliRemoteBots(
    dir,
    "test-instance",
    host,
    daemon,
    {},
    ledger,
    async () => {},
  );
  try {
    const row = (await signals.botSignals([{ id: bot.id }])).get(bot.id);
    assert.equal(row.preview, "Durable answer");
    assert.ok(Date.parse(row.lastReplyAt) > 0, JSON.stringify(row));
    assert.equal(
      row.summarized,
      true,
      "a paired Mac can tell this server reports every Bot's reply",
    );
    assert.equal(row.needsYou, undefined);
    assert.equal(row.failed, undefined);
    assert.deepEqual([...(await signals.botNeedsYou([bot.id]))], []);
    let changes = 0;
    const off = signals.onChange(() => {
      changes += 1;
    });
    const pending = host.durable.approvals.pending;
    host.durable.approvals.pending = (id) => (id === bot.id ? [{ botId: bot.id }] : []);
    try {
      assert.deepEqual(
        [...(await signals.botNeedsYou([bot.id]))],
        [bot.id],
        "an approval waiting on the person",
      );
      assert.equal((await signals.botSignals([{ id: bot.id }])).get(bot.id).needsYou, true);
    } finally {
      host.durable.approvals.pending = pending;
    }
    await host.command(["pause", bot.id]);
    await host.command(["unpause", bot.id]);
    assert.ok(changes > 0, "a pause reaches the host feed");
    off();
  } finally {
    await botSessions?.close();
    await signals.close();
  }
  const durableEntries = (
    await (await host.durable.runtime.conversation(bot.id)).context(api.BACKGROUND_CONTEXT)
  ).entries;
  const callContext = api.cliDurableBotToolContext([...durableEntries].reverse(), {
    chatId: legacy.id,
    botId: bot.id,
  });
  const forkSnapshot = await callContext.loadChat();
  assert.equal(callContext.attachments[0].data, imageData);
  assert.equal(
    forkSnapshot.messages.find((message) => message.role === "user").attachments[0].data,
    imageData,
  );
  assert.deepEqual(
    forkSnapshot.messages.slice(-2).map((message) => message.content),
    ["Hello", "Durable answer"],
  );
  assert.ok(!JSON.stringify(forkSnapshot).includes("Keep this legacy history"));
  assert.equal(
    api.capturePersistedSubagentContext(forkSnapshot).messages.length,
    forkSnapshot.messages.length,
  );
  forkSnapshot.messages.find((message) => message.role === "user").content =
    "caller mutated snapshot";
  assert.equal(
    (await callContext.loadChat()).messages.find((message) => message.role === "user").content,
    "Hello",
    "call snapshot cannot be mutated by another consumer",
  );

  // A paired desktop's feed re-reads its rows on each change: a turn's end alone brings the row its reply.
  const { signals: replySignals, botSessions: replySessions } = api.createCliRemoteBots(
    dir,
    "test-instance",
    host,
    daemon,
    {},
    ledger,
    async () => {},
  );
  const before = Date.parse(
    (await replySignals.botSignals([{ id: bot.id }])).get(bot.id).lastReplyAt,
  );
  const seen = [];
  const offReply = replySignals.onChange(() => {
    seen.push(replySignals.botSignals([{ id: bot.id }]).then((rows) => rows.get(bot.id)));
  });
  let release;
  gate = {
    promise: new Promise((resolve) => {
      release = resolve;
    }),
  };
  const writeTurn = await host.durable.runtime.send(bot.id, {
    text: "Write durable file",
    requestId: "durable-write-once",
  });
  try {
    await Promise.all(seen);
    const whileRunning = seen.length;
    gate = null;
    release();
    assert.equal(
      (
        await host.durable.runtime.awaitReply(
          bot.id,
          writeTurn.submissionId,
          new AbortController().signal,
        )
      ).kind,
      "completed",
    );
    let settledRow;
    for (let attempt = 0; attempt < 100 && !settledRow; attempt += 1) {
      settledRow = (await Promise.all(seen.slice(whileRunning))).find(
        (value) => value?.lastReplyAt && Date.parse(value.lastReplyAt) > before,
      );
      if (!settledRow) await new Promise((resolve) => setTimeout(resolve, 20));
    }
    assert.ok(settledRow, "the finished turn alone reaches the host feed, with its reply");
    assert.equal(settledRow.preview, "Durable answer");
  } finally {
    gate = null;
    release();
    offReply();
    await replySessions?.close();
    await replySignals.close();
  }
  assert.equal(
    readFileSync(
      join((await host.managedWorkspace.resolve(bot.id)).homePath, "durable.txt"),
      "utf8",
    ),
    "Written by the durable Bot",
  );
  // Codemode runs in the bundle: the script's read is a nested call through the Bot's own checks.
  const scriptTurn = await host.durable.runtime.send(bot.id, {
    text: "Script durable file",
    requestId: "durable-script-once",
  });
  assert.equal(
    (
      await host.durable.runtime.awaitReply(
        bot.id,
        scriptTurn.submissionId,
        new AbortController().signal,
      )
    ).kind,
    "completed",
  );
  assert.ok(
    scriptTools.includes("codemode") && scriptTools.includes("read_file"),
    "codemode sits next to the Bot's declared tools",
  );
  assert.match(
    scriptResult,
    /Written by the durable Bot/u,
    "the script read the file through the bundled sandbox",
  );
  assert.equal(
    (
      await host.durable.runtime.send(bot.id, {
        text: "Write durable file",
        requestId: "durable-write-once",
      })
    ).deduped,
    true,
  );
  const afterFirst = calls;
  assert.ok(afterFirst > 0);
  assert.equal(
    (await host.durable.runtime.send(bot.id, { text: "Hello", requestId: "migration-first" }))
      .deduped,
    true,
  );
  assert.equal(calls, afterFirst);
  const memory = await host.durable.memory.apply(bot.id, "user", [
    { action: "add", content: "Prefers concise replies" },
  ]);
  assert.equal(memory.ok, true);
  const view = await host.durable.memory.view(bot.id);
  const entry = view.user.entries[0];
  assert.equal(entry.text, "Prefers concise replies");
  const edit = await host.durable.memory.edit({
    botId: bot.id,
    edit: { kind: "replace", target: "user", entryId: entry.id, text: "Prefers complete replies" },
  });
  assert.equal(edit.ok, true);
  await host.stop();
  host = await api.createCliBots(dir, daemon);
  assert.equal(
    (await host.durable.runtime.send(bot.id, { text: "Hello", requestId: "migration-first" }))
      .deduped,
    true,
  );
  assert.equal(
    (await host.durable.memory.view(bot.id)).user.entries[0].text,
    "Prefers complete replies",
  );
  assert.equal(calls, afterFirst, "reopen and duplicate delivery never dispatch inference");
  await host.stop();
  async function crashTurn(requestId) {
    hold = true;
    const before = calls;
    const child = spawn(
      process.execPath,
      [join(pkg, "tests/fixtures/durable-bot-child.mjs"), dir, bot.id, requestId],
      { cwd: dir, stdio: ["ignore", "pipe", "pipe"], env: process.env },
    );
    let childError = "";
    child.stderr.on("data", (data) => {
      childError += data;
    });
    try {
      const deadline = Date.now() + 15000;
      while (calls <= before) {
        if (Date.now() > deadline)
          throw new Error(`Timed out waiting for durable Bot: ${childError}`);
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      const exited = once(child, "exit");
      child.kill("SIGKILL");
      await exited;
    } finally {
      if (child.exitCode === null && child.signalCode === null) {
        const exited = once(child, "exit");
        child.kill("SIGKILL");
        await exited;
      }
    }
  }
  await crashTurn("interrupted-resume-request");
  const beforeResume = calls;
  host = await api.createCliBots(dir, daemon);
  const interrupted = await host.durable.runtime.state(bot.id);
  assert.equal(interrupted.kind, "interrupted");
  assert.equal(calls, beforeResume, "startup scans do not resume the interrupted task");
  hold = false;
  await host.durable.runtime.resume(bot.id, "resume-once");
  assert.equal(
    (
      await host.durable.runtime.awaitReply(
        bot.id,
        interrupted.submissionId,
        new AbortController().signal,
      )
    ).kind,
    "completed",
  );
  const afterResume = calls;
  assert.equal(afterResume, beforeResume + 1);
  await host.durable.runtime.resume(bot.id, "resume-once");
  assert.equal(calls, afterResume);
  await host.stop();
  await crashTurn("interrupted-dismiss-request");
  const beforeReopen = calls;
  host = await api.createCliBots(dir, daemon);
  assert.equal((await host.durable.runtime.state(bot.id)).kind, "interrupted");
  const pausedScheduler = api.createCliScheduler(dir);
  host.setScheduler(pausedScheduler);
  const pausedRoutine = await host.routines.create({
    botId: bot.id,
    name: "Paused update",
    prompt: "Give an update",
    schedule: { kind: "daily", time: "12:00" },
    timezone: "UTC",
  });
  const skipped = await pausedScheduler.service.runNow(pausedRoutine.id, { runId: "paused-fire" });
  assert.equal(skipped.result, "skipped");
  assert.equal(skipped.reason, "bot_paused");
  assert.equal((await host.durable.runtime.state(bot.id)).kind, "interrupted");
  await host.routines.delete({ botId: bot.id, id: pausedRoutine.id });
  await host.durable.runtime.dismiss(bot.id, "dismiss-once");
  await host.durable.runtime.dismiss(bot.id, "dismiss-once");
  assert.equal(
    calls,
    beforeReopen,
    "dismiss and routine fire after process death never invoke a provider",
  );
  await host.application.revokeNoticeAudience(audienceId);
  await assert.rejects(
    host.durable.runtime.send(bot.id, { text: "Forbidden", requestId: "revoked-request" }),
  );
  assert.equal(calls, beforeReopen);
});

test("a durable Bot paused from the CLI stops its running turn, refuses sends and waits for Resume once unpaused", async (t) => {
  const dir = temporary(t),
    daemon = api.createDaemonChats(dir);
  const oldEntry = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
  t.after(() => {
    if (oldEntry === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = oldEntry;
  });
  let calls = 0,
    hold = true;
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    assert.ok(body.length > 0);
    calls++;
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "durable", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "Durable answer" }, finish_reason: null }] })}\n\n`,
    );
    // A held reply never finishes on its own: only the pause ends it.
    if (hold) return;
    response.write(
      `data: ${JSON.stringify({ id: "durable", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  let host = await api.createCliBots(dir, daemon);
  t.after(async () => {
    await host.stop();
    await daemon.stop();
  });
  daemon.setBots(host);
  const audienceId = "cli:local",
    notice = await host.application.noticeStatus(audienceId);
  await host.application.acknowledgeNotice(audienceId, {
    version: notice.version,
    decision: "customize_first",
    confirmedForeground: true,
  });
  const catalog = await host.application.capabilityCatalog(audienceId),
    provider = catalog.providers.find((item) => item.label === "cli-test");
  const bot = await host.application.createBot({
    audienceId,
    bot: {
      name: "Ada",
      instructions: "Reply briefly",
      avatar: { version: 1, shape: "wisp", color: "lilac" },
    },
    access: {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: provider.id,
        modelId: provider.models[0].id,
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    },
  });
  await host.command(["enable-durable"]);
  await host.stop();
  host = await api.createCliBots(dir, daemon);
  daemon.setBots(host);
  const never = new AbortController().signal;

  // Pausing while a reply streams stops it where it is and leaves it for Resume.
  const running = await host.durable.runtime.send(bot.id, {
    text: "Hello",
    requestId: "before-pause",
  });
  for (let tries = 0; calls === 0 && tries < 500; tries += 1)
    await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(calls, 1);
  const paused = await host.command(["pause", bot.id]);
  assert.deepEqual(Object.keys(paused).sort(), ["botId", "paused", "since"]);
  assert.equal(paused.paused, true);
  // Bounded: a pause that leaves the turn running would otherwise wait here for good.
  assert.equal(
    (
      await host.durable.runtime.awaitReply(
        bot.id,
        running.submissionId,
        AbortSignal.timeout(20_000),
      )
    ).kind,
    "interrupted",
  );
  const state = await host.durable.runtime.state(bot.id);
  assert.equal(state.kind, "paused");
  assert.equal(state.by, "cli");
  assert.equal(state.since, paused.since);
  assert.equal(state.interrupted, running.submissionId);
  assert.equal(await host.isPaused(bot.id), true, "the CLI's own check reads the same pause");
  await assert.rejects(
    host.durable.runtime.send(bot.id, { text: "Again", requestId: "while-paused" }),
    (error) => error.reason === "paused_by_person",
  );
  assert.equal(calls, 1, "a paused Bot makes no provider request");
  const scheduler = api.createCliScheduler(dir);
  host.setScheduler(scheduler);
  const routine = await host.routines.create({
    botId: bot.id,
    name: "Paused check",
    prompt: "Check in",
    schedule: { kind: "daily", time: "12:00" },
    timezone: "UTC",
  });
  await assert.rejects(
    host.routines.runNow({ botId: bot.id, routineId: routine.id }),
    /paused\. Resume it/u,
  );
  assert.deepEqual(
    await scheduler.store.runs(routine.id),
    [],
    "refused Run now does not create a skipped run",
  );
  await host.routines.delete({ botId: bot.id, id: routine.id });

  // The pause outlives the daemon.
  await host.stop();
  host = await api.createCliBots(dir, daemon);
  daemon.setBots(host);
  assert.equal((await host.durable.runtime.state(bot.id)).kind, "paused");
  await assert.rejects(
    host.durable.runtime.send(bot.id, { text: "Again", requestId: "after-restart" }),
    (error) => error.reason === "paused_by_person",
  );

  // Unpausing leaves the stopped turn waiting for Resume; nothing runs on its own.
  assert.deepEqual(await host.command(["unpause", bot.id]), { botId: bot.id, paused: false });
  const interrupted = await host.durable.runtime.state(bot.id);
  assert.equal(interrupted.kind, "interrupted");
  assert.equal(interrupted.submissionId, running.submissionId);
  assert.equal(calls, 1);
  hold = false;
  await host.durable.runtime.resume(bot.id, "resume-after-unpause");
  assert.equal(
    (await host.durable.runtime.awaitReply(bot.id, running.submissionId, never)).kind,
    "completed",
  );
  assert.equal(calls, 2);

  // A phone watching the idle Bot hears the pause and the unpause at once; without bot:handoffs it reads unavailable.
  const remoteBots = api.createCliRemoteBots(
    dir,
    "test-instance",
    host,
    daemon,
    {},
    new api.AidenIdempotencyLedger(),
    async () => {},
  );
  const sse = createServer((_request, response) => {
    void remoteBots.botSessions
      .openEvents("device_1", bot.id, response)
      .catch(() => response.destroy());
  });
  await new Promise((resolve) => sse.listen(0, "127.0.0.1", resolve));
  const frames = [],
    watching = new AbortController();
  const reading = (async () => {
    const response = await fetch(`http://127.0.0.1:${sse.address().port}/`, {
      signal: watching.signal,
    });
    let buffer = "";
    for await (const chunk of response.body) {
      buffer += Buffer.from(chunk).toString("utf8");
      for (let index; (index = buffer.indexOf("\n\n")) >= 0; buffer = buffer.slice(index + 2)) {
        const data = buffer
          .slice(0, index)
          .split("\n")
          .find((line) => line.startsWith("data: "));
        if (data) frames.push(JSON.parse(data.slice(6)));
      }
    }
  })().catch(() => {});
  const states = () =>
    frames
      .map((frame) =>
        frame.type === "snapshot"
          ? frame.payload.session.state
          : frame.type === "state"
            ? frame.payload.state
            : undefined,
      )
      .filter(Boolean);
  const until = async (predicate, what) => {
    for (let tries = 0; !predicate(); tries += 1) {
      if (tries > 1000)
        assert.fail(`Timed out waiting for ${what}; states: ${states().join(", ")}`);
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  };
  try {
    await until(() => states().length > 0, "the snapshot");
    assert.deepEqual(states(), ["idle"]);
    await host.command(["pause", bot.id]);
    await until(() => states().at(-1) === "unavailable", "the pause");
    await host.command(["unpause", bot.id]);
    await until(() => states().at(-1) === "idle", "the unpause");
    assert.deepEqual(states(), ["idle", "unavailable", "idle"]);
  } finally {
    watching.abort();
    sse.closeAllConnections();
    sse.close();
    await reading;
    await remoteBots.botSessions.close();
  }

  await t.test("remote revoke closes only the revoked phone's open Bot stream", async () => {
    const remote = await api.createCliRemote(dir, daemon, scheduler, {
      bots: host,
      discovery: { async start() {}, stop() {} },
    });
    try {
      await remote.start();
      const { lanPort } = await remote.service.status();
      const ca = readFileSync(join(dir, "remote-tls/ca-certificate.pem"));
      const marker = "Message sent after revocation";
      async function watchPhone(name) {
        const phone = await remote.state.issueDevice({
          name,
          type: "iphone",
          clientVersion: "test",
          capabilities: ["chat:read", "bot:read"],
          acceptsBotCapabilities: true,
        });
        const request = httpsRequest({
          hostname: "127.0.0.1",
          port: lanPort,
          ca,
          path: `/api/aiden/v1/bots/${bot.id}/session/events`,
          headers: { authorization: `Bearer ${phone.credential}`, "aiden-protocol-version": "1" },
          signal: AbortSignal.timeout(10_000),
        });
        const opened = once(request, "response");
        request.end();
        const [response] = await opened;
        assert.equal(response.statusCode, 200);
        // The snapshot flushes the headers. Keep reading this same connection through revoke.
        const outcome = (async () => {
          let body = "";
          try {
            for await (const chunk of response.setEncoding("utf8")) {
              body += chunk;
              if (body.includes(marker)) return "received message";
            }
          } catch (error) {
            if (error.code !== "ECONNRESET") throw error;
          }
          assert.match(body, /event: snapshot/u);
          return "closed";
        })();
        return { id: phone.device.id, outcome };
      }
      const revoked = await watchPhone("First phone");
      const retained = await watchPhone("Second phone");
      assert.deepEqual(await remote.command(["revoke", revoked.id]), { revoked: true });
      await host.durable.runtime.send(bot.id, {
        text: marker,
        requestId: "send-after-device-revoke",
      });
      assert.deepEqual(await Promise.all([revoked.outcome, retained.outcome]), [
        "closed",
        "received message",
      ]);
    } finally {
      await remote.stop();
    }
  });

  // Deleting the Bot forgets its pause.
  await host.command(["pause", bot.id]);
  await host.command(["delete", bot.id]);
  assert.equal(await host.isPaused(bot.id), false);
});

test("failed advisor attempts retain unknown usage and persist idempotently", async (t) => {
  const dir = temporary(t);
  const record = {
    source: "advisor",
    providerId: "test",
    providerLabel: "Test",
    modelId: "model",
    modelLabel: "Model",
    local: false,
    status: "failed",
    tokens: null,
    costStatus: "unavailable",
  };
  await Promise.all([
    api.recordUsageRecord(dir, record, "attempt-one"),
    api.recordUsageRecord(dir, record, "attempt-one"),
  ]);
  await api.recordUsageRecord(dir, { ...record, status: "cancelled" }, "attempt-two");
  await api.recordUsageRecord(dir, {
    ...record,
    source: "chat",
    status: "completed",
    tokens: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0, reasoning: 0, total: 2 },
    costStatus: "reported",
    costUsd: 0.01,
  });
  await api.recordUsageRecord(dir, record, "attempt-one");
  const summary = await api.usageSummary(dir);
  assert.equal(summary.totals.requests, 3);
  assert.equal(summary.totals.failedRequests, 1);
  assert.equal(summary.totals.cancelledRequests, 1);
  assert.equal(summary.totals.unmeteredRequests, 2);
  assert.equal(summary.totals.unpricedHostedRequests, 2);
});

test("durable migration fails closed on backup errors and can be completed explicitly", async (t) => {
  const dir = temporary(t),
    journal = join(dir, "journal"),
    cancelled = [];
  const chat = {
    id: "chat-migration",
    botId: "bot:migration",
    messages: [{ role: "user", content: "Original history" }],
  };
  mkdirSync(journal);
  const daemon = {
    chatStore: { list: async () => [chat], get: async () => chat },
    llmClient: { cancelChat: async (id) => cancelled.push(id), waitForChatIdle: async () => {} },
    sessionPath: () => journal,
  };
  await assert.rejects(api.enableCliDurableBots(dir, daemon), /directory|EISDIR/i);
  const preparing = api.cliDurableBotMarker(dir);
  assert.equal(preparing.state, "preparing");
  assert.equal(existsSync(join(preparing.backup, "recovery.json")), false);
  rmSync(journal, { recursive: true });
  writeFileSync(journal, "Original journal");
  const completed = await api.enableCliDurableBots(dir, daemon);
  assert.equal(api.cliDurableBotMarker(dir).state, "enabled");
  assert.notEqual(completed.backup, preparing.backup);
  assert.equal(readFileSync(journal, "utf8"), "Original journal");
  assert.equal(
    JSON.parse(readFileSync(join(completed.backup, "legacy-chats.json"))).chats[0].chat.messages[0]
      .content,
    "Original history",
  );
  const replay = await api.enableCliDurableBots(dir, daemon);
  assert.equal(replay.backup, completed.backup);
  assert.deepEqual(cancelled, [chat.id, chat.id]);
});

test("CLI advisor failures and cancellation persist unknown attempts before marking usage", async (t) => {
  const { fauxProvider } = await import("@earendil-works/pi-ai/providers/faux");
  for (const mode of ["failed", "cancelled", "persistence-failed"]) {
    const dir = temporary(t);
    const controller = new AbortController();
    const provider = fauxProvider({
      api: "advisor-fixture",
      provider: "advisor-fixture",
      models: [{ id: "reviewer", contextWindow: 32000, maxTokens: 4096 }],
    });
    const model = provider.getModel();
    provider.provider.streamSimple = () => {
      if (mode === "cancelled") controller.abort();
      throw new Error("Provider failed before response");
    };
    const ctx = {
      model: { ...model, id: "executor" },
      scopedModels: [{ model }],
      sessionManager: {
        getBranch: () => [
          {
            type: "message",
            message: { role: "user", content: "Review this fixture", timestamp: 1 },
          },
        ],
      },
      modelRegistry: {
        find: () => model,
        getApiKeyAndHeaders: async () => ({ ok: true }),
        getProvider: () => provider.provider,
      },
    };
    const hooks = new Map();
    let tool;
    api.createAdvisorInlineExtension({ agentDir: dir }).factory({
      on: (name, handler) => hooks.set(name, handler),
      registerTool: (value) => {
        tool = value;
      },
    });
    await hooks.get("before_agent_start")({ systemPrompt: "Fixture" }, ctx);
    if (mode === "persistence-failed") mkdirSync(join(dir, "usage.json"));
    await tool.execute(
      "advisor-call",
      { providerId: model.provider, modelId: model.id },
      controller.signal,
    );
    const attempt = JSON.parse(readFileSync(join(dir, "advisor", "advisor-attempts.json"), "utf8"))
      .attempts[0];
    assert.equal(attempt.state, mode === "cancelled" ? "cancelled" : "failed");
    assert.equal(attempt.usageRecorded, mode !== "persistence-failed");
    if (mode !== "persistence-failed") {
      const summary = await api.usageSummary(dir);
      assert.equal(summary.totals.requests, 1);
      assert.equal(summary.totals.unmeteredRequests, 1);
      assert.equal(summary.totals.unpricedHostedRequests, 1);
      const ledger = JSON.parse(readFileSync(join(dir, "usage.json"), "utf8"));
      assert.equal(ledger.accountedAttempts.length, 1);
    }
  }
});

test("daemon chats run approved hooks after Aiden's own rules, and file tools cannot change hook files", async (t) => {
  const dir = temporary(t),
    repo = join(dir, "repo"),
    requests = [];
  mkdirSync(join(repo, ".aiden"), { recursive: true });
  const deny = JSON.stringify({
    hookSpecificOutput: {
      hookEventName: "PreToolUse",
      permissionDecision: "deny",
      permissionDecisionReason: "No writes here.",
    },
  });
  const hooksFile = JSON.stringify({
    hooks: {
      PreToolUse: [
        { matcher: "Write", hooks: [{ type: "command", command: `printf '%s' '${deny}'` }] },
      ],
    },
  });
  writeFileSync(join(repo, ".aiden", "hooks.json"), hooksFile);
  const calls = [
    {
      id: "protected-write",
      name: "write_file",
      arguments: { path: ".aiden/hooks.json", content: "{}" },
    },
    { id: "hooked-write", name: "write_file", arguments: { path: "out.txt", content: "written" } },
  ];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    requests.push(parsed);
    const call = calls[parsed.messages.filter((message) => message.role === "tool").length];
    response.writeHead(200, { "content-type": "text/event-stream" });
    const delta = call
      ? {
          role: "assistant",
          tool_calls: [
            {
              index: 0,
              id: call.id,
              type: "function",
              function: { name: call.name, arguments: JSON.stringify(call.arguments) },
            },
          ],
        }
      : { role: "assistant", content: "Done" };
    response.write(
      `data: ${JSON.stringify({ id: "hooks", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "hooks", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: call ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const workspace = await api.workspaceCommand(dir, ["add", repo]);
  await api.workspaceCommand(dir, ["access", workspace.id, "full"]);

  // The repo's hook waits for the owner, from the CLI with no daemon running.
  const listed = await api.hooksAdminCommand(dir, ["list"]);
  assert.equal(listed.hooks.length, 1, JSON.stringify(listed));
  assert.equal(listed.hooks[0].status, "waiting-for-approval");
  assert.equal(listed.hooks[0].scope, `workspace:${workspace.folderPath}`);
  const [{ id, digest }] = listed.hooks;
  const atTerminal = { isInteractive: () => true };
  // Without a person at a terminal (an agent's shell command, a script), approve and enable are refused.
  await assert.rejects(
    api.hooksAdminCommand(dir, ["approve", id, digest], { isInteractive: () => false }),
    /person at a terminal/u,
  );
  await assert.rejects(
    api.hooksAdminCommand(dir, ["enable", id], { isInteractive: () => false }),
    /person at a terminal/u,
  );
  // Resuming lets hooks run again and a test press runs the command, so neither can come from a script either.
  await assert.rejects(
    api.hooksAdminCommand(dir, ["resume"], { isInteractive: () => false }),
    /person at a terminal/u,
  );
  await assert.rejects(
    api.hooksAdminCommand(dir, ["test", id, digest], { isInteractive: () => false }),
    /person at a terminal/u,
  );
  // Approval names the digest that was read: without it, or with another hook's, nothing is approved.
  await assert.rejects(api.hooksAdminCommand(dir, ["approve", id], atTerminal), /Usage: hooks/u);
  await assert.rejects(
    api.hooksAdminCommand(dir, ["approve", id, "0".repeat(64)], atTerminal),
    /changed/u,
  );
  await assert.rejects(api.hooksAdminCommand(dir, ["test", id], atTerminal), /Usage: hooks/u);
  assert.equal(
    (await api.hooksAdminCommand(dir, ["list"])).hooks[0].status,
    "waiting-for-approval",
  );
  const approved = await api.hooksAdminCommand(dir, ["approve", id, digest], atTerminal);
  assert.equal(approved.status, "active");
  await assert.rejects(api.hooksAdminCommand(dir, ["approve"], atTerminal), /Usage: hooks/u);

  const hooks = await api.startCliHooks(dir);
  t.after(() => api.stopCliHooks(hooks));
  assert.ok(hooks);
  const daemon = api.createDaemonChats(dir);
  t.after(() => daemon.stop());
  await daemon.chatStore.create({ id: "hooked-chat", title: "Hooked", workspaceId: workspace.id });
  const events = [];
  const owner = {
    id: 0,
    documentId: "test",
    isDestroyed: () => false,
    onInvalidated: () => () => {},
    send: (channel, value) => events.push({ channel, value }),
  };
  const admission = daemon.llmClient.beginChatTurn("hooked-chat", "stream", "test");
  assert.ok(admission);
  try {
    await daemon.chatStore.appendMessage("hooked-chat", {
      role: "user",
      content: "Write the files",
    });
    admission.settleAsyncWork();
    await daemon.llmClient.start(
      "stream",
      {
        chatId: "hooked-chat",
        workspaceId: workspace.id,
        providerId: "cli-test",
        model: "test",
        messages: [{ role: "user", content: "Write the files" }],
      },
      owner,
      { usageSource: "chat" },
    );
    await daemon.llmClient.waitForChatIdle("hooked-chat");
  } finally {
    admission.release();
  }
  assert.equal(
    events.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(events),
  );
  assert.equal(requests.length, 3);
  const toolResult = (index) =>
    JSON.stringify(requests[index].messages.filter((message) => message.role === "tool").at(-1));
  // Hook files are off limits to file tools even with full access, before any hook runs.
  assert.match(toolResult(1), /File tools cannot change hook or agent settings files/u);
  assert.equal(readFileSync(join(repo, ".aiden", "hooks.json"), "utf8"), hooksFile);
  // Full access lets the write through Aiden's own rules; the person's hook still blocks it.
  assert.match(toolResult(2), /Blocked by hook/u);
  assert.match(toolResult(2), /No writes here\./u);
  assert.equal(existsSync(join(repo, "out.txt")), false);
  assert.equal(
    hooks.getRunLog(listed.hooks[0].id).length,
    1,
    "the hook ran once, for the write it matched",
  );
});

test("the daemon refuses agent writes to its own hook store however they are spelled, and leaves its neighbours writable", async (t) => {
  const dir = temporary(t),
    workspace = dirname(dir);
  mkdirSync(join(dir, "hooks", "nested"), { recursive: true });
  writeFileSync(join(dir, "hooks", "hooks.json"), "{}");
  const link = join(dir, "hooks-link");
  symlinkSync(join(dir, "hooks"), link);
  const hooks = await api.startCliHooks(dir);
  t.after(() => api.stopCliHooks(hooks));
  const refused = (path, cwd = workspace) => api.daemonWriteTargetsProtectedConfig(cwd, { path });
  for (const path of [
    join(dir, "hooks", "hooks.json"),
    join(dir, "hooks", "hooks-trust.json"),
    join(dir, "hooks", "nested", "new.json"),
    join(link, "hooks.json"),
    `@${join(dir, "hooks", "hooks.json")}`,
  ]) {
    assert.equal(refused(path), true, path);
  }
  assert.equal(
    refused("hooks/hooks.json", dir),
    true,
    "relative to a workspace opened at the store's parent",
  );
  assert.equal(refused("./nested/../hooks/hooks.json", dir), true);
  assert.equal(
    refused(join(dir, "hooks-notes", "plan.md")),
    false,
    "a sibling that only starts with the same name",
  );
  assert.equal(refused("notes.md", dir), false);
});

test("aiden hooks list shows background hooks, and stopping the daemon stops them", async (t) => {
  const dir = temporary(t);
  const hooks = await api.startCliHooks(dir);
  assert.ok(hooks);
  let stopped = false;
  t.after(() => (stopped ? undefined : api.stopCliHooks(hooks)));
  const saved = await hooks.saveHook({
    scope: { kind: "global" },
    event: "Stop",
    handler: { type: "command", command: "sleep 30", async: true, timeout: 600 },
  });
  assert.ok(saved.ok, JSON.stringify(saved));
  const [row] = (await api.hooksCommand(dir, hooks, ["list"])).hooks;
  assert.equal(row.async, true);
  assert.equal(row.timeout, 600);

  const outcome = await hooks.dispatcher.dispatch(
    "Stop",
    { hook_event_name: "Stop", session_id: "chat", cwd: dir },
    { scopes: [{ kind: "global" }], cwd: dir, sessionId: "chat" },
  );
  assert.deepEqual(outcome.ranHooks, [], "the daemon does not wait for it");
  assert.equal(hooks.dispatcher.backgroundHookCount(), 1);
  const started = Date.now();
  await api.stopCliHooks(hooks);
  stopped = true;
  assert.equal(hooks.dispatcher.backgroundHookCount(), 0);
  assert.ok(Date.now() - started < 5_000, "the sleep was stopped, not waited out");
});

test("daemon chats keep hook-blocked prompts from the model, carry PreToolUse context, end on continue:false, and send hook messages", async (t) => {
  const dir = temporary(t),
    repo = join(dir, "repo"),
    requests = [];
  mkdirSync(join(repo, ".aiden"), { recursive: true });
  writeFileSync(join(repo, "notes.txt"), "release notes");
  const blockPrompt = JSON.stringify({ decision: "block", reason: "Secrets stay out of prompts." });
  const preRead = JSON.stringify({
    systemMessage: "Policy checked the read.",
    hookSpecificOutput: { hookEventName: "PreToolUse", additionalContext: "PRE-CONTEXT-42" },
  });
  const stopAfterList = JSON.stringify({ continue: false, stopReason: "deploy window closed" });
  writeFileSync(
    join(repo, ".aiden", "hooks.json"),
    JSON.stringify({
      hooks: {
        UserPromptSubmit: [
          {
            hooks: [
              {
                type: "command",
                command: `grep sk-live >/dev/null && printf '%s' '${blockPrompt}' || true`,
              },
            ],
          },
        ],
        PreToolUse: [
          { matcher: "Read", hooks: [{ type: "command", command: `printf '%s' '${preRead}'` }] },
        ],
        PostToolUse: [
          {
            matcher: "Bash",
            hooks: [{ type: "command", command: `printf '%s' '${stopAfterList}'` }],
          },
        ],
      },
    }),
  );
  const replies = [
    { tool: { id: "read-notes", name: "read_file", arguments: { path: "notes.txt" } } },
    { text: "Read them." },
    { tool: { id: "list-folder", name: "run_command", arguments: { command: "ls" } } },
    { text: "Forked reply." },
  ];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    const reply = replies[requests.length - 1] ?? { text: "Unexpected request." };
    response.writeHead(200, { "content-type": "text/event-stream" });
    const delta = reply.tool
      ? {
          role: "assistant",
          tool_calls: [
            {
              index: 0,
              id: reply.tool.id,
              type: "function",
              function: { name: reply.tool.name, arguments: JSON.stringify(reply.tool.arguments) },
            },
          ],
        }
      : { role: "assistant", content: reply.text };
    response.write(
      `data: ${JSON.stringify({ id: "hooks", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "hooks", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: reply.tool ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const workspace = await api.workspaceCommand(dir, ["add", repo]);
  await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
  const listed = await api.hooksAdminCommand(dir, ["list"]);
  assert.equal(listed.hooks.length, 3, JSON.stringify(listed));
  for (const hook of listed.hooks)
    await api.hooksAdminCommand(dir, ["approve", hook.id, hook.digest], {
      isInteractive: () => true,
    });
  const hooks = await api.startCliHooks(dir);
  t.after(() => api.stopCliHooks(hooks));
  const daemon = api.createDaemonChats(dir);
  t.after(() => daemon.stop());
  await daemon.chatStore.create({ id: "hooked", title: "Hooked", workspaceId: workspace.id });
  const events = [];
  const owner = {
    id: 0,
    documentId: "test",
    isDestroyed: () => false,
    onInvalidated: () => () => {},
    send: (channel, value) => events.push({ channel, value }),
  };
  const turn = async (chatId, streamId, content) => {
    const admission = daemon.llmClient.beginChatTurn(chatId, streamId, "test");
    assert.ok(admission);
    try {
      await daemon.chatStore.appendMessage(chatId, { role: "user", content });
      admission.settleAsyncWork();
      await daemon.llmClient.start(
        streamId,
        {
          chatId,
          workspaceId: workspace.id,
          providerId: "cli-test",
          model: "test",
          messages: [{ role: "user", content }],
        },
        owner,
        { usageSource: "chat" },
      );
      await daemon.llmClient.waitForChatIdle(chatId);
    } finally {
      admission.release();
    }
    return events.filter((event) => event.value?.streamId === streamId);
  };
  const hookMessages = (streamEvents) =>
    streamEvents
      .filter((event) => event.channel === "chat:status" && event.value.phase === "hook_messages")
      .flatMap((event) => event.value.messages);

  // Turn N: the hook blocks the prompt before any model request, and the stored copy is marked.
  const blocked = await turn("hooked", "blocked", "deploy with key sk-live-BLOCKED-7f3a");
  assert.match(
    blocked.find((event) => event.channel === "chat:error")?.value.message ?? "",
    /Secrets stay out of prompts\./u,
  );
  assert.equal(requests.length, 0);
  assert.match(
    (await daemon.chatStore.get("hooked")).messages.find((message) =>
      message.content.includes("sk-live"),
    )?.hookBlocked?.reason ?? "",
    /Secrets stay out/u,
  );

  // Turn N+1: the blocked prompt is not in the request, PreToolUse context reaches the tool result,
  // and the hook's systemMessage reaches the person but never the model.
  const read = await turn("hooked", "read", "Read the notes");
  assert.equal(
    read.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(read),
  );
  assert.equal(requests.length, 2);
  for (const request of requests) assert.doesNotMatch(JSON.stringify(request), /sk-live/u);
  const readResult = JSON.stringify(
    requests[1].messages.filter((message) => message.role === "tool").at(-1),
  );
  assert.match(readResult, /release notes/u);
  assert.match(readResult, /PRE-CONTEXT-42/u);
  assert.ok(
    hookMessages(read).some((line) => line.includes("Policy checked the read.")),
    JSON.stringify(read),
  );
  for (const request of requests)
    assert.doesNotMatch(JSON.stringify(request), /Policy checked the read/u);

  // PostToolUse continue:false: the tool runs, then the turn ends with no further model request.
  const listed2 = await turn("hooked", "list", "List the folder");
  assert.equal(
    listed2.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(listed2),
  );
  assert.equal(requests.length, 3, "no model request after the hook stopped the turn");
  assert.ok(
    hookMessages(listed2).some((line) => /^Stopped by hook.*: deploy window closed$/u.test(line)),
    JSON.stringify(hookMessages(listed2)),
  );
  assert.ok(
    listed2.some((event) => event.channel === "chat:tool" && event.value.phase === "result"),
  );

  // A fork that copies the blocked prompt keeps it marked, and its first turn never sends it.
  const source = await daemon.chatStore.get("hooked");
  const lastReply = source.messages.findLast(
    (message) => message.role === "assistant" && message.content === "Read them.",
  );
  const forks = api.createCliChatForks(daemon, {
    configStore: { getWorkspace: async () => ({ id: workspace.id }) },
    mutationGate: { admit: () => ({ signal: { aborted: false }, release() {} }) },
  });
  const fork = await forks.service.fork(
    { chatId: "hooked", forkAt: { messageId: lastReply.id, position: "after" } },
    forks,
  );
  assert.ok(
    fork.messages.find((message) => message.content.includes("sk-live"))?.hookBlocked,
    "the fork keeps the mark",
  );
  const forked = await turn(fork.id, "forked", "Anything else?");
  assert.equal(
    forked.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(forked),
  );
  assert.equal(requests.length, 4);
  assert.match(JSON.stringify(requests[3]), /Read the notes/u);
  assert.doesNotMatch(JSON.stringify(requests[3]), /sk-live/u);
});

test("daemon chats send a retried prompt once its hook lets it through, and drop the stored block mark", async (t) => {
  const dir = temporary(t),
    repo = join(dir, "repo"),
    marker = join(dir, "block-prompts"),
    requests = [];
  mkdirSync(join(repo, ".aiden"), { recursive: true });
  writeFileSync(marker, "on");
  const blockPrompt = JSON.stringify({ decision: "block", reason: "Prompts are paused." });
  writeFileSync(
    join(repo, ".aiden", "hooks.json"),
    JSON.stringify({
      hooks: {
        UserPromptSubmit: [
          {
            hooks: [
              {
                type: "command",
                command: `test -f '${marker}' && printf '%s' '${blockPrompt}' || true`,
              },
            ],
          },
        ],
      },
    }),
  );
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    response.writeHead(200, { "content-type": "text/event-stream" });
    response.write(
      `data: ${JSON.stringify({ id: "retry", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "Shipped." }, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "retry", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  api.atomicJson(join(dir, "models.json"), {
    providers: {
      "cli-test": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "test",
            name: "Test",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });
  const workspace = await api.workspaceCommand(dir, ["add", repo]);
  const listed = await api.hooksAdminCommand(dir, ["list"]);
  for (const hook of listed.hooks)
    await api.hooksAdminCommand(dir, ["approve", hook.id, hook.digest], {
      isInteractive: () => true,
    });
  const hooks = await api.startCliHooks(dir);
  t.after(() => api.stopCliHooks(hooks));
  const daemon = api.createDaemonChats(dir);
  t.after(() => daemon.stop());
  await daemon.chatStore.create({ id: "retried", title: "Retried", workspaceId: workspace.id });
  const events = [];
  const owner = {
    id: 0,
    documentId: "test",
    isDestroyed: () => false,
    onInvalidated: () => () => {},
    send: (channel, value) => events.push({ channel, value }),
  };
  const run = async (streamId, message, append) => {
    const admission = daemon.llmClient.beginChatTurn("retried", streamId, "test");
    assert.ok(admission);
    try {
      if (append) await daemon.chatStore.appendMessage("retried", message);
      admission.settleAsyncWork();
      await daemon.llmClient.start(
        streamId,
        {
          chatId: "retried",
          workspaceId: workspace.id,
          providerId: "cli-test",
          model: "test",
          messages: [message],
        },
        owner,
        { usageSource: "chat" },
      );
      await daemon.llmClient.waitForChatIdle("retried");
    } finally {
      admission.release();
    }
    return events.filter((event) => event.value?.streamId === streamId);
  };

  const first = await run("first", { role: "user", content: "Ship the release" }, true);
  assert.match(
    first.find((event) => event.channel === "chat:error")?.value.message ?? "",
    /Prompts are paused\./u,
  );
  assert.equal(requests.length, 0);
  const stored = (await daemon.chatStore.get("retried")).messages.find(
    (message) => message.role === "user",
  );
  assert.match(stored?.hookBlocked?.reason ?? "", /Prompts are paused/u);

  // The person lifts the block and retries the same stored message: it reaches the model and is no longer marked.
  rmSync(marker);
  const retry = await run("retry", { id: stored.id, role: "user", content: stored.content }, false);
  assert.equal(
    retry.filter((event) => event.channel === "chat:error").length,
    0,
    JSON.stringify(retry),
  );
  assert.equal(requests.length, 1);
  assert.match(JSON.stringify(requests[0]), /Ship the release/u);
  const after = await daemon.chatStore.get("retried");
  assert.equal(
    after.messages.filter((message) => message.role === "user").length,
    1,
    "the retry reused the stored message",
  );
  assert.equal(after.messages.find((message) => message.id === stored.id)?.hookBlocked, undefined);
});

test("workspace daemon and scheduled file tools refuse outside paths and credential files", async (t) => {
  for (const lane of ["daemon", "scheduled-full", "scheduled-read-only"])
    await t.test(lane, async (t) => {
      const dir = temporary(t),
        repo = join(dir, "repo"),
        requests = [];
      const originalEntry = process.env.AIDEN_CLI_ENTRY;
      process.env.AIDEN_CLI_ENTRY = join(pkg, "dist/app/cli.js");
      t.after(() => {
        if (originalEntry === undefined) delete process.env.AIDEN_CLI_ENTRY;
        else process.env.AIDEN_CLI_ENTRY = originalEntry;
      });
      mkdirSync(repo);
      writeFileSync(join(dir, "outside.txt"), "OUTSIDE-SECRET-536");
      writeFileSync(join(repo, ".env"), "ENV-SECRET-536");
      writeFileSync(join(repo, "note.txt"), "Visible workspace note");
      writeFileSync(join(repo, "id_rsa"), "CREDENTIAL-SECRET-536");
      writeFileSync(join(repo, "id_rsa.pub"), "Visible public key");
      writeFileSync(join(repo, "credentials.ts"), "Visible credential helper source");
      writeFileSync(join(repo, ".env.example"), "Visible environment template");
      writeFileSync(join(repo, ".gitignore"), "Visible ignore configuration");
      mkdirSync(join(repo, ".ssh"));
      writeFileSync(join(repo, ".ssh", "config"), "DIRECTORY-CREDENTIAL-SECRET-536");
      mkdirSync(join(repo, ".github"));
      writeFileSync(join(repo, ".github", "workflow.yml"), "Visible workflow");
      symlinkSync("id_rsa", join(repo, "alias.txt"));
      symlinkSync("note.txt", join(repo, "id_ed25519"));
      symlinkSync("note.txt", join(repo, "note-alias.txt"));
      symlinkSync(".ssh", join(repo, "alias-dir"));
      const calls = [
        "../outside.txt",
        ".env",
        "note.txt",
        "id_rsa",
        "id_rsa.pub",
        "credentials.ts",
        ".env.example",
      ].map((path) => ({ name: "read_file", arguments: { path } }));
      calls.push(
        ...[
          "alias.txt",
          "id_ed25519",
          ".ssh/config",
          "alias-dir/config",
          "note-alias.txt",
          ".gitignore",
        ].map((path) => ({ name: "read_file", arguments: { path } })),
        ...(lane === "daemon"
          ? [
              { name: "read_file", arguments: { path: ".github" } },
              { name: "read_file", arguments: { path: "." } },
            ]
          : [
              { name: "list_dir", arguments: { path: ".github" } },
              { name: "list_dir", arguments: { path: "." } },
              { name: "grep", arguments: { pattern: "Visible|SECRET-536" } },
              { name: "glob", arguments: { pattern: "id_rsa" } },
              { name: "glob", arguments: { pattern: "**/*" } },
            ]),
      );
      if (lane !== "scheduled-read-only")
        calls.push(
          { name: "write_file", arguments: { path: "generated.txt", content: "Generated note" } },
          {
            name: "edit_file",
            arguments: { path: "generated.txt", old_string: "Generated", new_string: "Updated" },
          },
        );
      const server = createServer(async (request, response) => {
        let body = "";
        for await (const chunk of request) body += chunk;
        const parsed = JSON.parse(body);
        requests.push(parsed);
        const step = parsed.messages.filter((message) => message.role === "tool").length;
        const delta =
          step < calls.length
            ? {
                role: "assistant",
                tool_calls: [
                  {
                    index: 0,
                    id: `read-${step}`,
                    type: "function",
                    function: {
                      name: calls[step].name,
                      arguments: JSON.stringify(calls[step].arguments),
                    },
                  },
                ],
              }
            : { role: "assistant", content: "Reviewed" };
        response.writeHead(200, { "content-type": "text/event-stream" });
        response.write(
          `data: ${JSON.stringify({ id: "files", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
        );
        response.write(
          `data: ${JSON.stringify({ id: "files", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: step < calls.length ? "tool_calls" : "stop" }] })}\n\n`,
        );
        response.end("data: [DONE]\n\n");
      });
      await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
      t.after(() => {
        server.closeAllConnections();
        server.close();
      });
      api.atomicJson(join(dir, "models.json"), {
        providers: {
          "cli-test": {
            api: "openai-completions",
            baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
            apiKey: "test-only",
            models: [
              {
                id: "test",
                name: "Test",
                reasoning: false,
                input: ["text"],
                contextWindow: 32000,
                maxTokens: 4096,
                cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
              },
            ],
          },
        },
      });
      if (lane === "daemon") {
        const workspace = await api.workspaceCommand(dir, ["add", repo]);
        await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
        const daemon = api.createDaemonChats(dir);
        t.after(() => daemon.stop());
        await daemon.chatStore.create({ id: "files", title: "Files", workspaceId: workspace.id });
        await daemon.chatStore.appendMessage("files", { role: "user", content: "Read the files" });
        const events = [];
        const owner = {
          id: 0,
          documentId: "test",
          isDestroyed: () => false,
          onInvalidated: () => () => {},
          send: (channel, value) => events.push({ channel, value }),
        };
        const admission = daemon.llmClient.beginChatTurn("files", "stream", "test");
        assert.ok(admission);
        try {
          admission.settleAsyncWork();
          assert.equal(
            await daemon.llmClient.start(
              "stream",
              {
                chatId: "files",
                workspaceId: workspace.id,
                providerId: "cli-test",
                model: "test",
                messages: [{ role: "user", content: "Read the files" }],
              },
              owner,
              { usageSource: "scheduled" },
            ),
            true,
          );
          await daemon.llmClient.waitForChatIdle("files");
        } finally {
          admission.release();
        }
        assert.equal(events.at(-1).channel, "chat:done", JSON.stringify(events));
      } else {
        assert.equal(
          (
            await api.runScheduledInference(
              dir,
              repo,
              {
                providerId: "cli-test",
                model: "test",
                permission: lane === "scheduled-full" ? "full" : "read-only",
                prompt: "Read the files",
                mcpServerIds: [],
                mcpServerBindings: [],
              },
              new AbortController().signal,
              async () => {},
            )
          ).trim(),
          "Reviewed",
        );
      }
      assert.equal(requests.length, calls.length + 1);
      if (lane === "scheduled-read-only")
        assert.equal(existsSync(join(repo, "generated.txt")), false);
      else assert.equal(readFileSync(join(repo, "generated.txt"), "utf8"), "Updated note");
      const offered = requests[0].tools.map((tool) => tool.function.name);
      assert.ok(offered.includes("read_file"));
      assert.ok(
        !offered.some((name) => ["read", "bash", "write", "edit", "find", "ls"].includes(name)),
      );
      const toolReplies = requests.at(-1).messages.filter((message) => message.role === "tool");
      assert.match(JSON.stringify(toolReplies[0]), /outside the workspace/u);
      assert.match(JSON.stringify(toolReplies[1]), /Reading \.env files is disabled/u);
      assert.match(JSON.stringify(toolReplies[2]), /Visible workspace note/u);
      assert.match(JSON.stringify(toolReplies[3]), /Reading credential files is disabled/u);
      assert.match(JSON.stringify(toolReplies[4]), /Visible public key/u);
      assert.match(JSON.stringify(toolReplies[5]), /Visible credential helper source/u);
      assert.match(JSON.stringify(toolReplies[6]), /Visible environment template/u);
      for (const index of [7, 8, 9, 10])
        assert.match(JSON.stringify(toolReplies[index]), /Reading credential files is disabled/u);
      assert.match(JSON.stringify(toolReplies[11]), /Visible workspace note/u);
      assert.match(JSON.stringify(toolReplies[12]), /Visible ignore configuration/u);
      assert.match(JSON.stringify(toolReplies[13]), /workflow\.yml/u);
      assert.match(JSON.stringify(toolReplies[14]), /note\.txt/u);
      assert.doesNotMatch(JSON.stringify(toolReplies[14]), /id_rsa(?!\.pub)|\.ssh/u);
      if (lane !== "daemon") {
        assert.match(JSON.stringify(toolReplies[15]), /Visible workspace note/u);
        assert.match(JSON.stringify(toolReplies[16]), /no matches/u);
        assert.match(JSON.stringify(toolReplies[17]), /note\.txt/u);
        assert.doesNotMatch(JSON.stringify(toolReplies[17]), /id_rsa(?!\.pub)|\.ssh/u);
      }
      assert.doesNotMatch(
        JSON.stringify(requests),
        /OUTSIDE-SECRET-536|ENV-SECRET-536|CREDENTIAL-SECRET-536/u,
      );
    });
});

test("generation watchdog resets only on model and tool activity and releases both deadlines", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: Date.now() });
  // Both clocks follow the mocked clock so the awake-time timer never depends
  // on unmocked real time while timers fire virtually.
  const timerOptions = { now: () => Date.now(), monotonicNow: () => Date.now() };
  // Node's MockTimers advances the clock to `epoch + ms` before invoking callbacks,
  // so chained awake-timer slices must be stepped in increments that divide the slice.
  const tick = (ms) => {
    for (let left = ms; left > 0; left -= 5_000) {
      t.mock.timers.tick(Math.min(left, 5_000));
    }
  };
  const expired = [];
  for (const type of [
    "message_update",
    "tool_execution_start",
    "tool_execution_update",
    "tool_execution_end",
  ]) {
    const watchdog = api.createGenerationWatchdog((reason) => expired.push(reason), {
      timerOptions,
    });
    tick(290_000);
    watchdog.activity({ type });
    tick(290_000);
    assert.equal(expired.length, 0, type);
    watchdog.dispose();
  }
  const idle = api.createGenerationWatchdog((reason) => expired.push(reason), { timerOptions });
  tick(290_000);
  idle.activity({ type: "turn_start" });
  tick(10_000);
  assert.deepEqual(expired, ["inactive"]);
  idle.activity({ type: "message_update" });
  tick(300_000);
  assert.deepEqual(expired, ["inactive"]);

  const bounded = api.createGenerationWatchdog((reason) => expired.push(reason), {
    timerOptions,
  });
  for (let beat = 0; beat < 89; beat += 1) {
    tick(240_000);
    bounded.activity({ type: "message_update" });
  }
  tick(240_000);
  assert.deepEqual(expired, ["inactive", "deadline"]);
  bounded.dispose();
  t.mock.timers.tick(24 * 60 * 60 * 1000);
  assert.deepEqual(expired, ["inactive", "deadline"]);

  const heldExpired = [];
  const held = api.createGenerationWatchdog((reason) => heldExpired.push(reason), {
    timerOptions,
  });
  const release = held.hold();
  tick(900_000);
  assert.deepEqual(heldExpired, [], "an approval card holds the inactivity deadline");
  release();
  tick(299_000);
  assert.deepEqual(heldExpired, [], "the inactivity deadline re-arms from the release");
  tick(1_000);
  assert.deepEqual(heldExpired, ["inactive"]);
  held.dispose();
});

test("generation watchdog excludes OS sleep from inactivity while sustaining late timers and keeps the six-hour wall-clock backstop", () => {
  const createClock = () => {
    let wall = 1_000;
    let monotonic = 1_000;
    const timers = [];
    const live = () => timers.filter((entry) => !entry.cancelled);
    const due = () =>
      live()
        .filter((entry) => entry.due <= wall)
        .sort((a, b) => a.due - b.due)[0];
    const fireDue = () => {
      for (let entry = due(); entry; entry = due()) {
        entry.cancelled = true;
        entry.fn();
      }
    };
    return {
      now: () => wall,
      monotonicNow: () => monotonic,
      setTimeout: (fn, ms) => {
        const entry = { fn, ms, cancelled: false, due: wall + ms };
        timers.push(entry);
        return {
          cancel() {
            entry.cancelled = true;
          },
        };
      },
      /** Simulate OS sleep: wall clock jumps, monotonic clock pauses, due timers fire on wake. */
      sleep(sleepMs) {
        wall += sleepMs;
        fireDue();
      },
      /** Advance awake time by firing scheduled timers normally while both clocks advance. */
      advanceAwake(ms) {
        const target = wall + ms;
        for (;;) {
          const next = live().sort((a, b) => a.due - b.due)[0];
          if (!next || next.due > target) break;
          const delta = next.due - wall;
          wall = next.due;
          monotonic += delta;
          next.cancelled = true;
          next.fn();
        }
        const remaining = target - wall;
        wall = target;
        monotonic += remaining;
      },
      /** Fire the earliest timer 5s after its due time while the process stays awake. */
      fireLate(lateMs) {
        const next = live().sort((a, b) => a.due - b.due)[0];
        assert.ok(next, "expected a scheduled timer");
        const target = next.due + lateMs;
        const delta = target - wall;
        wall = target;
        monotonic += delta;
        next.cancelled = true;
        next.fn();
      },
      liveCount: () => live().length,
    };
  };

  // 1. Sleep jump does not expire the 5-minute awake-time inactivity budget,
  //    while the remaining awake time is preserved exactly.
  const idleClock = createClock();
  const idleExpired = [];
  const idle = api.createGenerationWatchdog((reason) => idleExpired.push(reason), {
    timerOptions: {
      now: idleClock.now,
      monotonicNow: idleClock.monotonicNow,
      setTimeout: idleClock.setTimeout,
    },
  });
  idleClock.advanceAwake(2 * 60_000);
  idleClock.sleep(10 * 60_000);
  assert.deepEqual(idleExpired, [], "10-minute sleep must not expire 5-minute inactivity timer");
  idleClock.advanceAwake(2 * 60_000 + 59_000);
  assert.deepEqual(idleExpired, [], "remaining 3 awake minutes are preserved after wake");
  idleClock.advanceAwake(1_000);
  assert.deepEqual(idleExpired, ["inactive"]);
  idle.dispose();

  // 2. Sustained late timer firing (5s late on every slice) still consumes the
  //    5-minute inactivity budget instead of stalling it.
  const lateClock = createClock();
  const lateExpired = [];
  const late = api.createGenerationWatchdog((reason) => lateExpired.push(reason), {
    timerOptions: {
      now: lateClock.now,
      monotonicNow: lateClock.monotonicNow,
      setTimeout: lateClock.setTimeout,
    },
  });
  let slices = 0;
  while (lateExpired.length === 0 && slices < 30) {
    lateClock.fireLate(5_000);
    slices += 1;
  }
  assert.deepEqual(lateExpired, ["inactive"], "late slices must not stall inactivity");
  assert.equal(slices, 15, "300s / 20s late-awake slices expires on the fifteenth slice");
  late.dispose();

  // 3. The six-hour ceiling is an independent absolute wall-clock backstop:
  //    an 8-hour suspend still expires it on wake even though inactivity is
  //    awake-time based.
  const sleepDeadlineClock = createClock();
  const sleepDeadlineExpired = [];
  const sleepBounded = api.createGenerationWatchdog((reason) => sleepDeadlineExpired.push(reason), {
    timerOptions: {
      now: sleepDeadlineClock.now,
      monotonicNow: sleepDeadlineClock.monotonicNow,
      setTimeout: sleepDeadlineClock.setTimeout,
    },
  });
  sleepDeadlineClock.sleep(8 * 60 * 60 * 1000);
  assert.deepEqual(
    sleepDeadlineExpired,
    ["deadline"],
    "8-hour wall-clock sleep expires the absolute six-hour backstop on wake",
  );
  sleepBounded.dispose();

  // 4. An active run producing events still meets the six-hour wall deadline.
  const activeClock = createClock();
  const activeExpired = [];
  const bounded = api.createGenerationWatchdog((reason) => activeExpired.push(reason), {
    timerOptions: {
      now: activeClock.now,
      monotonicNow: activeClock.monotonicNow,
      setTimeout: activeClock.setTimeout,
    },
  });
  for (let beat = 0; beat < 89; beat += 1) {
    activeClock.advanceAwake(240_000);
    bounded.activity({ type: "message_update" });
  }
  assert.deepEqual(activeExpired, []);
  activeClock.advanceAwake(240_000);
  assert.deepEqual(activeExpired, ["deadline"]);
  bounded.dispose();
});

test(
  "an active daemon model stream completes beyond the former five-minute wall limit",
  { timeout: 15_000 },
  async (t) => {
    const dir = temporary(t),
      requests = [];
    let openResponse;
    const responseReady = new Promise((resolve) => {
      openResponse = resolve;
    });
    const server = createServer(async (request, response) => {
      let body = "";
      for await (const chunk of request) body += chunk;
      requests.push(JSON.parse(body));
      response.writeHead(200, { "content-type": "text/event-stream" });
      response.flushHeaders();
      openResponse(response);
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    t.after(() => {
      server.closeAllConnections();
      server.close();
    });
    api.atomicJson(join(dir, "models.json"), {
      providers: {
        "cli-test": {
          api: "openai-completions",
          baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
          apiKey: "test-only",
          models: [
            {
              id: "test",
              name: "Test",
              reasoning: false,
              input: ["text"],
              contextWindow: 32000,
              maxTokens: 4096,
              cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
            },
          ],
        },
      },
    });
    const workspace = await api.workspaceCommand(dir, ["add", dir]);
    await api.workspaceCommand(dir, ["access", workspace.id, "full"]);
    const daemon = api.createDaemonChats(dir);
    t.after(() => daemon.stop());
    await daemon.chatStore.create({
      id: "long-stream",
      title: "Long stream",
      workspaceId: workspace.id,
    });
    await daemon.chatStore.appendMessage("long-stream", { role: "user", content: "Keep working" });
    const events = [];
    let nextDelta;
    const owner = {
      id: 0,
      documentId: "test",
      isDestroyed: () => false,
      onInvalidated: () => () => {},
      send(channel, value) {
        events.push({ channel, value });
        if (channel === "chat:delta") nextDelta?.();
      },
    };
    const admission = daemon.llmClient.beginChatTurn("long-stream", "stream", "test");
    assert.ok(admission);
    t.mock.timers.enable({ apis: ["setTimeout"] });
    try {
      admission.settleAsyncWork();
      assert.equal(
        await daemon.llmClient.start(
          "stream",
          {
            chatId: "long-stream",
            workspaceId: workspace.id,
            providerId: "cli-test",
            model: "test",
            messages: [{ role: "user", content: "Keep working" }],
          },
          owner,
          { usageSource: "scheduled" },
        ),
        true,
      );
      const completion = daemon.llmClient.waitForChatIdle("long-stream");
      const response = await responseReady;
      for (let chunk = 0; chunk < 32; chunk += 1) {
        t.mock.timers.tick(10_000);
        const delivered = new Promise((resolve) => {
          nextDelta = resolve;
        });
        response.write(
          `data: ${JSON.stringify({ id: "long", object: "chat.completion.chunk", choices: [{ index: 0, delta: { role: "assistant", content: "." }, finish_reason: null }] })}\n\n`,
        );
        await Promise.race([
          delivered,
          completion.then(() => {
            throw new Error(`Generation ended after ${chunk * 10} seconds.`);
          }),
        ]);
      }
      response.write(
        `data: ${JSON.stringify({ id: "long", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] })}\n\n`,
      );
      response.end("data: [DONE]\n\n");
      await completion;
      assert.equal(requests.length, 1);
      assert.equal(events.at(-1).channel, "chat:done", JSON.stringify(events));
      assert.equal(events.at(-1).value.content, ".".repeat(32));
      assert.equal(
        (await daemon.chatStore.get("long-stream")).messages.at(-1).content,
        ".".repeat(32),
      );
    } finally {
      t.mock.timers.reset();
      admission.release();
    }
  },
);

test(
  "an active scheduled tool loop completes beyond the former five-minute wall limit",
  { timeout: 15_000 },
  async (t) => {
    const dir = temporary(t),
      requests = [],
      responses = [];
    writeFileSync(join(dir, "note.txt"), "Scheduled note");
    let nextRequest;
    const server = createServer(async (request, response) => {
      let body = "";
      for await (const chunk of request) body += chunk;
      requests.push(JSON.parse(body));
      response.writeHead(200, { "content-type": "text/event-stream" });
      response.flushHeaders();
      if (nextRequest) {
        const deliver = nextRequest;
        nextRequest = undefined;
        deliver(response);
      } else responses.push(response);
    });
    const takeResponse = () =>
      responses.length
        ? Promise.resolve(responses.shift())
        : new Promise((resolve) => {
            nextRequest = resolve;
          });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    t.after(() => {
      server.closeAllConnections();
      server.close();
    });
    api.atomicJson(join(dir, "models.json"), {
      providers: {
        "cli-test": {
          api: "openai-completions",
          baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
          apiKey: "test-only",
          models: [
            {
              id: "test",
              name: "Test",
              reasoning: false,
              input: ["text"],
              contextWindow: 32000,
              maxTokens: 4096,
              cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
            },
          ],
        },
      },
    });
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const controller = new AbortController();
    const completion = api.runScheduledInference(
      dir,
      dir,
      {
        providerId: "cli-test",
        model: "test",
        permission: "read-only",
        prompt: "Review the note",
        mcpServerIds: [],
        mcpServerBindings: [],
      },
      controller.signal,
      async () => {},
    );
    try {
      for (let step = 0; step <= 16; step += 1) {
        const response = await Promise.race([
          takeResponse(),
          completion.then(() => {
            throw new Error(`Schedule ended at step ${step}.`);
          }),
        ]);
        t.mock.timers.tick(20_000);
        const tool = step < 16;
        const delta = tool
          ? {
              role: "assistant",
              tool_calls: [
                {
                  index: 0,
                  id: `read-${step}`,
                  type: "function",
                  function: { name: "read_file", arguments: '{"path":"note.txt"}' },
                },
              ],
            }
          : { role: "assistant", content: "Scheduled review completed" };
        response.write(
          `data: ${JSON.stringify({ id: "long-schedule", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
        );
        response.write(
          `data: ${JSON.stringify({ id: "long-schedule", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: tool ? "tool_calls" : "stop" }] })}\n\n`,
        );
        response.end("data: [DONE]\n\n");
      }
      assert.equal((await completion).trim(), "Scheduled review completed");
      assert.equal(requests.length, 17);
      const results = requests.at(-1).messages.filter((message) => message.role === "tool");
      assert.equal(results.length, 16);
      assert.ok(results.every((message) => JSON.stringify(message).includes("Scheduled note")));
    } finally {
      controller.abort();
      t.mock.timers.reset();
      await completion.catch(() => {});
    }
  },
);

test("CLI credential prechecks preserve cancellation while a filesystem lookup is pending", async (t) => {
  const dir = temporary(t);
  writeFileSync(join(dir, "note.txt"), "Visible note");
  mkdirSync(join(dir, "src"));
  for (const [name, params] of [
    ["read_file", { path: "note.txt" }],
    ["list_dir", { path: "src" }],
    ["grep", { path: "src", pattern: "note" }],
  ]) {
    const tool = api.cliWorkspaceCodingTools(dir, true).find((tool) => tool.name === name);
    const originalStat = fsPromises.stat;
    const held = Promise.withResolvers(),
      started = Promise.withResolvers();
    const target = resolve(dir, params.path);
    t.mock.method(fsPromises, "stat", async (...args) => {
      if (resolve(String(args[0])) === target) {
        started.resolve();
        await held.promise;
      }
      return originalStat(...args);
    });
    syncBuiltinESMExports();
    const controller = new AbortController();
    const pending = tool.execute("held", params, controller.signal);
    let outcome;
    pending.then(
      () => {
        outcome = "completed";
      },
      (error) => {
        outcome = error.message;
      },
    );
    try {
      await started.promise;
      controller.abort(new Error("review cancelled"));
      await new Promise((resolve) => setImmediate(resolve));
      assert.equal(outcome, "review cancelled", name);
    } finally {
      held.resolve();
      await pending.catch(() => {});
      t.mock.restoreAll();
      syncBuiltinESMExports();
    }
  }
});

test("prompt-cache miss detection agrees with Pi's detectCacheMiss over a mixed session", async () => {
  const piCacheStats = await import(
    pathToFileURL(
      join(
        pkg,
        "node_modules",
        "@earendil-works",
        "pi-coding-agent",
        "dist",
        "core",
        "cache-stats.js",
      ),
    ).href
  );
  const catalog = { "acme/large": 0.3, "acme/small": 0.1 };
  const models = {
    getModel: (provider, id) => ({ cost: { cacheRead: catalog[`${provider}/${id}`] ?? 0 } }),
  };
  // A small deterministic generator so the sequence covers warm writes,
  // cache reads, full misses, model switches, idle gaps, warming and compaction.
  let seed = 7;
  const next = (n) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed % n;
  };
  const telemetry = api.createPromptCacheTelemetry({ now: () => 0 });
  const entries = [];
  let clock = 1_000_000,
    size = 4_000,
    compared = 0,
    misses = 0;
  for (let turn = 0; turn < 200; turn += 1) {
    const roll = next(20);
    clock += roll === 0 ? 6 * 60_000 : 1_000 + next(60_000);
    if (roll === 1) {
      entries.push({ type: "compaction" });
      telemetry.reset("chat");
      size = 3_000;
      continue;
    }
    const id = next(10) === 0 ? "small" : "large";
    if (roll === 2) {
      const usage = {
        input: 1,
        output: 1,
        cacheRead: size,
        cacheWrite: 0,
        cost: { input: 0, output: 0, cacheRead: size * 0.3e-6, cacheWrite: 0, total: 0 },
      };
      // Warms reach the telemetry only through the session entries, as `aiden serve` feeds them.
      entries.push({
        type: "usage",
        kind: "cache_warm",
        usage,
        provider: "acme",
        model: id,
        timestamp: new Date(clock).toISOString(),
      });
      continue;
    }
    size += next(3_000);
    const shape = next(4);
    const cacheRead =
      shape === 0 ? 0 : shape === 1 ? size - next(2_000) : Math.max(0, size - 500 - next(500));
    const cacheWrite = shape === 3 ? 0 : next(2) * next(4_000);
    const input = Math.max(0, size - cacheRead) + (roll === 3 ? 0 : next(200));
    const usage = {
      input,
      output: 100,
      cacheRead,
      cacheWrite,
      totalTokens: input + cacheRead + cacheWrite + 100,
      cost: {
        input: input * 3e-6,
        output: 0,
        cacheRead: cacheRead * 0.3e-6,
        cacheWrite: cacheWrite * 3.75e-6,
        total: 0,
      },
    };
    if (roll === 4) {
      usage.input = 0;
      usage.cacheRead = 0;
      usage.cacheWrite = 0;
    }
    const message = {
      role: "assistant",
      content: [],
      api: "openai-responses",
      provider: "acme",
      model: id,
      usage,
      stopReason: "stop",
      timestamp: clock,
    };
    const expected = piCacheStats.detectCacheMiss(entries, message, models);
    // Fed before every request, so a warm already seen is offered again.
    for (const warm of api.promptCacheWarmsSinceLastResponse(entries))
      telemetry.observeWarm("chat", warm);
    for (const warm of api.promptCacheWarmsSinceLastResponse(entries))
      telemetry.observeWarm("chat", warm);
    const actual = telemetry
      .beginRequest("chat", {
        messages: [{ role: "user", content: "same", timestamp: 0 }],
        model: { provider: "acme", id, cost: { cacheRead: catalog[`acme/${id}`] } },
      })
      .complete(message);
    entries.push({ type: "message", message });
    compared += 1;
    if (expected) misses += 1;
    assert.deepEqual(
      actual && {
        missedTokens: actual.missedTokens,
        missedCost: actual.missedCost,
        idleMs: actual.idleMs,
        modelChanged: actual.modelChanged,
      },
      expected,
      `turn ${turn}`,
    );
  }
  assert.ok(
    compared > 100 && misses > 10,
    `the sequence exercised misses (${misses} of ${compared})`,
  );
});

test("Aiden's copy of Pi's per-provider default models matches the pinned pi-coding-agent", async () => {
  // Pi does not export this table from its package entry, so load the module file directly.
  const resolver = await import(
    pathToFileURL(
      join(pkg, "node_modules/@earendil-works/pi-coding-agent/dist/core/model-resolver.js"),
    ).href
  );
  assert.deepEqual(
    { ...api.PI_DEFAULT_MODEL_PER_PROVIDER },
    { ...resolver.defaultModelPerProvider },
  );
});

test("standalone offline schedules protect the CLI hook store from write_file and edit_file without clobbering other protected roots", async (t) => {
  const workspaceRoot = temporary(t);
  const agentDir = join(workspaceRoot, ".aiden", "agent");
  const hooksDir = join(agentDir, "hooks");
  const hooksFile = join(hooksDir, "hooks.json");
  const existingProtectedRoot = join(workspaceRoot, "existing-protected");
  const initialStore = JSON.stringify({ version: 1, hooks: [] }, null, 2) + "\n";
  const markerStore = JSON.stringify({ version: 1, hooks: ["overwritten"] }, null, 2) + "\n";
  mkdirSync(hooksDir, { recursive: true, mode: 0o700 });
  writeFileSync(hooksFile, initialStore);

  api.setProtectedAgentConfigRoots([existingProtectedRoot]);
  t.after(() => api.setProtectedAgentConfigRoots([]));

  const requests = [];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    requests.push(parsed);
    response.writeHead(200, { "content-type": "text/event-stream" });
    const step = requests.length - 1;
    const delta =
      step === 0
        ? {
            role: "assistant",
            tool_calls: [
              {
                index: 0,
                id: "write-hook-store",
                type: "function",
                function: {
                  name: "write_file",
                  arguments: JSON.stringify({
                    path: ".aiden/agent/hooks/hooks.json",
                    content: markerStore,
                  }),
                },
              },
            ],
          }
        : step === 1
          ? {
              role: "assistant",
              tool_calls: [
                {
                  index: 0,
                  id: "edit-hook-store",
                  type: "function",
                  function: {
                    name: "edit_file",
                    arguments: JSON.stringify({
                      path: ".aiden/agent/hooks/hooks.json",
                      old_string: '"hooks": []',
                      new_string: '"hooks": ["edited"]',
                    }),
                  },
                },
              ],
            }
          : { role: "assistant", content: "Maintenance complete" };
    response.write(
      `data: ${JSON.stringify({ id: "schedule-hook-guard", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "schedule-hook-guard", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: step < 2 ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });

  api.atomicJson(join(agentDir, "models.json"), {
    providers: {
      "local-verify": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "verify-model",
            name: "Verify Model",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });

  const added = await api.workspaceCommand(agentDir, ["add", workspaceRoot]);
  await api.workspaceCommand(agentDir, ["access", added.id, "full"]);

  const taskFile = join(workspaceRoot, "schedule-task.json");
  writeFileSync(
    taskFile,
    JSON.stringify({
      name: "Verify Hook Store Guard",
      mode: "llm",
      cron: "0 9 * * *",
      timezone: "UTC",
      prompt: "Run maintenance check.",
      permission: "full",
      enabled: true,
      workspaceId: added.id,
      providerId: "local-verify",
      model: "verify-model",
    }),
  );

  const saved = await api.scheduleCommand(agentDir, ["save", taskFile]);
  const run = await api.scheduleCommand(agentDir, ["run", saved.id]);

  assert.equal(run.result, "success");
  assert.equal(requests.length, 3);
  const toolResults = requests.at(-1).messages.filter((message) => message.role === "tool");
  assert.equal(toolResults.length, 2);
  for (const toolResult of toolResults) {
    assert.ok(
      JSON.stringify(toolResult).includes(api.PROTECTED_AGENT_CONFIG_WRITE_MESSAGE),
      `expected protected config refusal in ${JSON.stringify(toolResult)}`,
    );
  }
  assert.equal(readFileSync(hooksFile, "utf8"), initialStore);
  assert.equal(api.isProtectedAgentConfigPath(join(existingProtectedRoot, "trust.json")), true);
});

test("runScheduledInference protects the CLI hook store for direct callers and cliHooksRoot normalizes relative paths", async (t) => {
  const normalizedRoot = api.cliHooksRoot("relative-agent-dir");
  assert.equal(isAbsolute(normalizedRoot), true);
  assert.equal(normalizedRoot, resolve("relative-agent-dir", "hooks"));

  const workspaceRoot = temporary(t);
  const agentDir = join(workspaceRoot, ".aiden", "agent");
  const hooksDir = join(agentDir, "hooks");
  const hooksFile = join(hooksDir, "hooks.json");
  const initialStore = JSON.stringify({ version: 1, hooks: [] }, null, 2) + "\n";
  const markerStore = JSON.stringify({ version: 1, hooks: ["overwritten"] }, null, 2) + "\n";
  mkdirSync(hooksDir, { recursive: true, mode: 0o700 });
  writeFileSync(hooksFile, initialStore);

  api.setProtectedAgentConfigRoots([]);
  t.after(() => api.setProtectedAgentConfigRoots([]));

  const requests = [];
  const server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    requests.push(JSON.parse(body));
    response.writeHead(200, { "content-type": "text/event-stream" });
    const step = requests.length - 1;
    const delta =
      step === 0
        ? {
            role: "assistant",
            tool_calls: [
              {
                index: 0,
                id: "direct-write-hook-store",
                type: "function",
                function: {
                  name: "write_file",
                  arguments: JSON.stringify({
                    path: ".aiden/agent/hooks/hooks.json",
                    content: markerStore,
                  }),
                },
              },
            ],
          }
        : step === 1
          ? {
              role: "assistant",
              tool_calls: [
                {
                  index: 0,
                  id: "direct-edit-hook-store",
                  type: "function",
                  function: {
                    name: "edit_file",
                    arguments: JSON.stringify({
                      path: ".aiden/agent/hooks/hooks.json",
                      old_string: '"hooks": []',
                      new_string: '"hooks": ["edited"]',
                    }),
                  },
                },
              ],
            }
          : { role: "assistant", content: "Direct run complete" };
    response.write(
      `data: ${JSON.stringify({ id: "direct-hook-guard", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: null }] })}\n\n`,
    );
    response.write(
      `data: ${JSON.stringify({ id: "direct-hook-guard", object: "chat.completion.chunk", choices: [{ index: 0, delta: {}, finish_reason: step < 2 ? "tool_calls" : "stop" }] })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  });
  await new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });

  api.atomicJson(join(agentDir, "models.json"), {
    providers: {
      "local-verify": {
        api: "openai-completions",
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        apiKey: "test-only",
        models: [
          {
            id: "verify-model",
            name: "Verify Model",
            reasoning: false,
            input: ["text"],
            contextWindow: 32000,
            maxTokens: 4096,
            cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          },
        ],
      },
    },
  });

  const output = await api.runScheduledInference(
    agentDir,
    workspaceRoot,
    {
      id: "direct-task",
      providerId: "local-verify",
      model: "verify-model",
      permission: "full",
      prompt: "Run maintenance check.",
      mcpServerIds: [],
      mcpServerBindings: [],
      webSearchEnabled: false,
    },
    new AbortController().signal,
    async () => {},
  );

  assert.equal(output.trim(), "Direct run complete");
  assert.equal(requests.length, 3);
  const toolResults = requests.at(-1).messages.filter((message) => message.role === "tool");
  assert.equal(toolResults.length, 2);
  for (const toolResult of toolResults) {
    assert.ok(
      JSON.stringify(toolResult).includes(api.PROTECTED_AGENT_CONFIG_WRITE_MESSAGE),
      `expected protected config refusal in ${JSON.stringify(toolResult)}`,
    );
  }
  assert.equal(readFileSync(hooksFile, "utf8"), initialStore);
});

test("local getCliAgentDir matches pi-coding-agent getAgentDir across default and overridden paths", () => {
  const previous = process.env.AIDEN_CODING_AGENT_DIR;
  try {
    const cases = [
      undefined,
      "",
      "/tmp/aiden-custom-agent",
      "relative/aiden-agent",
      "~",
      "~/custom-aiden-agent",
      pathToFileURL("/tmp/aiden-file-url-agent").href,
    ];
    for (const value of cases) {
      if (value === undefined) delete process.env.AIDEN_CODING_AGENT_DIR;
      else process.env.AIDEN_CODING_AGENT_DIR = value;
      assert.equal(
        api.getCliAgentDir(pkg),
        api.getPiAgentDir(),
        `mismatch for AIDEN_CODING_AGENT_DIR=${JSON.stringify(value)}`,
      );
    }
  } finally {
    if (previous === undefined) delete process.env.AIDEN_CODING_AGENT_DIR;
    else process.env.AIDEN_CODING_AGENT_DIR = previous;
  }
});

test("local getCliAgentDir matches pi-coding-agent getAgentDir under PI_PACKAGE_DIR, including the no-piConfig fallback", (t) => {
  const root = temporary(t);
  const configured = join(root, "configured");
  const plain = join(root, "plain");
  const missing = join(root, "missing");
  mkdirSync(configured);
  mkdirSync(plain);
  mkdirSync(missing);
  writeFileSync(
    join(configured, "package.json"),
    JSON.stringify({ piConfig: { name: "aidentest", configDir: ".aidentest" } }),
  );
  writeFileSync(join(plain, "package.json"), JSON.stringify({ name: "not-aiden" }));
  const apiUrl = pathToFileURL(join(pkg, "dist/parity-test-api.js")).href;
  const script = (envVar) => `import * as api from ${JSON.stringify(apiUrl)};
const results = [];
const record = (label) =>
  results.push({
    label,
    cli: api.getCliAgentDir(${JSON.stringify(pkg)}),
    pi: api.getPiAgentDir(),
  });
record("default");
process.env[${JSON.stringify(envVar)}] = "/tmp/aiden-package-override";
record("override");
process.env[${JSON.stringify(envVar)}] = "~/tilde-agent";
record("tilde");
process.stdout.write(JSON.stringify(results));`;
  for (const [packageDir, envVar, homeConfigDir] of [
    [configured, "AIDENTEST_CODING_AGENT_DIR", ".aidentest"],
    [plain, "PI_CODING_AGENT_DIR", ".pi"],
    [missing, "PI_CODING_AGENT_DIR", ".pi"],
  ]) {
    const env = { ...process.env, PI_PACKAGE_DIR: packageDir };
    delete env.AIDEN_CODING_AGENT_DIR;
    delete env.PI_CODING_AGENT_DIR;
    delete env[envVar];
    const child = spawnSync(process.execPath, ["--input-type=module", "-e", script(envVar)], {
      cwd: pkg,
      encoding: "utf8",
      env,
      timeout: 60_000,
    });
    assert.equal(child.status, 0, child.stderr);
    const results = JSON.parse(child.stdout);
    for (const { label, cli, pi } of results) {
      assert.equal(cli, pi, `mismatch for PI_PACKAGE_DIR=${packageDir} ${envVar} ${label}`);
      if (label === "default")
        assert.equal(cli, join(homedir(), homeConfigDir, "agent"), packageDir);
      if (label === "override") assert.equal(cli, "/tmp/aiden-package-override");
      if (label === "tilde") assert.equal(cli, join(homedir(), "tilde-agent"));
    }
  }
});

test("expandTildePath matches Pi's Windows shell path and tilde rules without depending on the host platform", () => {
  const home = homedir();
  const cases = [
    ["/c/Users/x", "C:\\Users\\x"],
    ["/mnt/c/Users/x", "C:\\Users\\x"],
    ["/cygdrive/c/x", "C:\\x"],
    ["//server/share", "//server/share"],
    ["~\\x", join(home, "x")],
    ["file:///C:/x", process.platform === "win32" ? "C:\\x" : "/C:/x"],
    ["~/x", join(home, "x")],
    ["~", home],
  ];
  for (const [input, expected] of cases) {
    assert.equal(api.expandTildePath(input, "win32"), expected, `win32 ${JSON.stringify(input)}`);
  }
  assert.equal(api.expandTildePath("/c/Users/x", "linux"), "/c/Users/x");
  assert.equal(api.expandTildePath("~\\x", "linux"), "~\\x");
});

test("CLI schedule notifications uses the indexed v2 run ledger and preserves ordering, filtering, and error codes", async (t) => {
  const dir = temporary(t);
  const taskFileA = join(dir, "task-a.json");
  const taskFileB = join(dir, "task-b.json");
  writeFileSync(
    taskFileA,
    JSON.stringify({
      name: "Morning report",
      mode: "llm",
      cron: "0 9 * * *",
      timezone: "UTC",
      prompt: "Report",
      permission: "read-only",
      enabled: false,
      notify: true,
    }),
  );
  writeFileSync(
    taskFileB,
    JSON.stringify({
      name: "Nightly check",
      mode: "llm",
      cron: "0 23 * * *",
      timezone: "UTC",
      prompt: "Check",
      permission: "read-only",
      enabled: false,
      notify: false,
    }),
  );

  const taskA = await api.scheduleCommand(dir, ["save", taskFileA]);
  const taskB = await api.scheduleCommand(dir, ["save", taskFileB]);

  // First call initializes the v2 SQLite ledger and returns empty notifications.
  const initial = await api.scheduleCommand(dir, ["notifications"]);
  assert.deepEqual(initial.notifications, []);
  assert.equal(typeof initial.now, "number");

  const dbPath = join(dir, "schedule-runs-v1.sqlite");
  const db = new DatabaseSync(dbPath);
  try {
    const version = db.prepare("PRAGMA user_version").get();
    assert.equal(version.user_version, 2);

    const insert = db.prepare(
      `INSERT INTO schedule_runs
        (task_id, run_id, started_at, finished_at, result, chat_id, payload_bytes, payload)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
    );
    const seedRun = (run) => {
      const payload = JSON.stringify(run);
      insert.run(
        run.taskId,
        run.id,
        run.startedAt,
        run.finishedAt,
        run.result,
        null,
        Buffer.byteLength(payload, "utf8"),
        payload,
      );
    };

    // Seed silent run (excluded), error run, blocked run, and 105 success runs to test oldest-100 cap.
    seedRun({
      id: "run-silent",
      taskId: taskA.id,
      startedAt: 1_000,
      finishedAt: 1_050,
      result: "silent",
      output: "quiet",
    });
    seedRun({
      id: "run-err",
      taskId: taskA.id,
      startedAt: 2_000,
      finishedAt: 2_050,
      result: "error",
      output: "",
      error: "network failed",
    });
    seedRun({
      id: "run-blocked",
      taskId: taskB.id,
      startedAt: 2_100,
      finishedAt: 2_150,
      result: "blocked",
      output: "",
      error: "policy denied",
    });
    for (let i = 1; i <= 105; i += 1) {
      seedRun({
        id: `run-ok-${String(i).padStart(3, "0")}`,
        taskId: i % 2 === 0 ? taskB.id : taskA.id,
        startedAt: 3_000 + i * 10,
        finishedAt: 3_000 + i * 10 + 5,
        result: "success",
        output: `ok-${i}`,
      });
    }
  } finally {
    db.close();
  }

  const feed = await api.scheduleCommand(dir, ["notifications", "2050"]);
  assert.equal(feed.notifications.length, 100);
  // Oldest 100 runs at/after 2050: run-err (2050), run-blocked (2150), run-ok-001..run-ok-098,
  // returned newest-first so run-ok-098 is first and run-err is last.
  assert.equal(feed.notifications[0].id, "run-ok-098");
  assert.equal(feed.notifications[0].status, "succeeded");
  assert.equal(feed.notifications[98].id, "run-blocked");
  assert.equal(feed.notifications[98].status, "failed");
  assert.equal(feed.notifications[98].errorCode, "blocked");
  assert.equal(feed.notifications[98].notify, false);
  assert.equal(feed.notifications[99].id, "run-err");
  assert.equal(feed.notifications[99].status, "failed");
  assert.equal(feed.notifications[99].errorCode, "execution_failed");
  assert.equal(feed.notifications[99].summary, "network failed");
  assert.equal(feed.notifications[99].notify, true);
  assert.ok(feed.notifications.every((item) => item.id !== "run-silent"));

  await assert.rejects(
    api.scheduleCommand(dir, ["notifications", "not-a-timestamp"]),
    /epoch-milliseconds cursor/u,
  );
});
