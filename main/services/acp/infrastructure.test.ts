import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { EventEmitter } from "node:events";
import { writeFileSync } from "node:fs";
import { request as httpRequest } from "node:http";
import path from "node:path";
import { PassThrough, Readable, Writable } from "node:stream";
import test from "node:test";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import {
  agent as acpAgent,
  methods,
  ndJsonStream,
  PROTOCOL_VERSION,
  RequestError,
} from "@agentclientprotocol/sdk";
import { Type } from "typebox";
import { Value } from "typebox/value";

import { createDeviceAgentTools } from "../devices/device-tools.js";
import { createTodoExtensionRuntime } from "../rpiv-todo/extension.js";
import { aidenLoopbackPorts } from "../loopback-ports.js";
import { buildChildEnvironment } from "./environment.js";
import {
  type AcpClientCapabilityOptions,
  type AcpClientHandlers,
  AcpConnection,
  agentErrorCode,
} from "./connection.js";
import {
  AcpHarnessError,
  MAX_STDERR_CAUSE_CODE_POINTS,
  extractStderrCrashCause,
  redactSecrets,
} from "./errors.js";
import { replaceSecretGroup } from "../../shared/redaction.js";
import { AcpMcpBridge, sanitizeSchema } from "./mcp-bridge.js";
import { AcpPidLedger } from "./pid-ledger.js";
import { AcpProcess } from "./process.js";
import { AcpSessionStore } from "./session-store.js";
import { FakeLauncher, fakeAgentEnv, tempDir } from "./test-support.js";

test("child environment keeps PATH but strips credentials, Electron switches and Aiden state", () => {
  const env = buildChildEnvironment(
    { strip: ["GEMINI_API_KEY"], set: { GEMINI_HOME: "/state" } },
    {
      PATH: "/usr/bin",
      HOME: "/home/me",
      gemini_api_key: "secret",
      ELECTRON_RUN_AS_NODE: "1",
      NODE_OPTIONS: "--inspect",
      AIDEN_TOKEN: "x",
      GEMINI_HOME: "/wrong",
    },
    "linux",
  );
  assert.equal(env.PATH, "/usr/bin");
  assert.equal(env.HOME, "/home/me");
  assert.equal(env.GEMINI_HOME, "/state");
  for (const name of ["gemini_api_key", "ELECTRON_RUN_AS_NODE", "NODE_OPTIONS", "AIDEN_TOKEN"]) {
    assert.equal(env[name], undefined, name);
  }
});

test("redaction removes tokens, keys and OAuth parameters", (t) => {
  const group = "test:acp-errors-opaque";
  const opaque = "acp-opaque-runtime-secret-5519";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaque]);

  const redacted = redactSecrets(
    `Bearer abcdefghijklmnop ya29.a0AbC AIzaSyD-abcdefghijklmnopqrstu https://u:pw@x/?code=4/abc&state=xyz refresh_token":"1//0gAbCdEfGhIjKlMnOpQrStUv eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36 -----BEGIN PRIVATE KEY-----\nSECRETKEYBODY\n-----END PRIVATE KEY----- ${opaque}`,
  );
  assert.doesNotMatch(
    redacted,
    /abcdefghijklmnop|ya29\.a0|AIzaSyD|u:pw|4\/abc|state=xyz|1\/\/0gAb|SflKxwRJSMeKKF2QT4fwpMeJf36|SECRETKEYBODY|acp-opaque-runtime-secret-5519/u,
  );
});

test("AcpProcess frames multiline ANSI stderr and redacts onStderrLine/stderrTail while preserving onRawStderrLine", async (t) => {
  const group = "test:acp-process-stderr-framing";
  const opaque = "acp-stderr-opaque-secret-9921";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaque]);

  const framedLines: string[] = [];
  const rawLines: string[] = [];
  const authLine =
    "__AIDEN_ANTIGRAVITY_AUTH_URL__https://accounts.google.com/o/oauth2/v2/auth?response_type=code&state=raw-state-123&redirect_uri=http%3A%2F%2F127.0.0.1%3A45678%2Fcb";
  const child = new AcpProcess({
    command: process.execPath,
    args: [
      "-e",
      `process.stderr.write(${JSON.stringify(`\x1b[31m{\x1b[0m\n  "err": "${opaque}"\n}\n${authLine}\n`)});`,
    ],
    cwd: tempDir(),
    env: { PATH: process.env.PATH ?? "" },
    onStderrLine: (line) => framedLines.push(line),
    onRawStderrLine: (line) => rawLines.push(line),
  });
  const exit = await child.exited;
  assert.equal(exit.code, 0);
  assert.equal(framedLines.length, 2);
  assert.equal(framedLines[0]!.includes("\x1b["), false);
  assert.equal(framedLines[0]!.includes(opaque), false);
  assert.ok(framedLines[0]!.startsWith("{\n") && framedLines[0]!.endsWith("\n}"));
  assert.equal(framedLines[1]!.includes("raw-state-123"), false);
  assert.equal(exit.stderrTail.includes(opaque), false);
  assert.equal(exit.stderrTail.includes("raw-state-123"), false);
  assert.equal(exit.stderrTail.includes("\x1b["), false);
  assert.ok(rawLines.includes(authLine), "raw observer receives intact OAuth sign-in URL");
});

test("AcpProcess settles exited when a redaction error occurs on stderr", async (t) => {
  const group = "test:acp-process-redaction-error";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, ["lone-\uD800-acp-secret-4411"]);
  const lines: string[] = [];
  const child = new AcpProcess({
    command: process.execPath,
    args: ["-e", `process.stderr.write("ordinary stderr line\\n");`],
    cwd: tempDir(),
    env: { PATH: process.env.PATH ?? "" },
    onStderrLine: (line) => lines.push(line),
  });
  const exit = await child.exited;
  assert.equal(exit.code, 0);
  assert.ok(lines.includes("ordinary stderr line"));
});

test("the process wrapper keeps protocol lines, drops stdout noise, and reports stderr lines", async () => {
  const lines: string[] = [];
  const noise: string[] = [];
  const child = new AcpProcess({
    command: process.execPath,
    args: [
      "-e",
      "process.stdout.write('Opening in existing browser session.\\n{\"jsonrpc\":\"2.0\"}\\n');process.stderr.write('first\\nsecond');",
    ],
    cwd: tempDir(),
    env: { PATH: process.env.PATH ?? "" },
    onStderrLine: (line) => lines.push(line),
    onStdoutNoise: (line) => noise.push(line),
  });
  const reader = child.input.getReader();
  const chunks: string[] = [];
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    chunks.push(Buffer.from(value).toString("utf8"));
  }
  const exit = await child.exited;
  assert.equal(chunks.join(""), '{"jsonrpc":"2.0"}\n');
  assert.deepEqual(noise, ["Opening in existing browser session."]);
  assert.deepEqual(lines, ["first", "second"]);
  assert.equal(exit.code, 0);
  assert.equal(child.ignoredStdoutLines, 1);
});

test("protocol lines split across many stdout chunks arrive whole and in order", async () => {
  const fake = Object.assign(new EventEmitter(), {
    pid: undefined,
    exitCode: null as number | null,
    signalCode: null as NodeJS.Signals | null,
    stdout: new PassThrough(),
    stderr: new PassThrough(),
    stdin: new PassThrough(),
    kill() {
      return true;
    },
  });
  const noise: string[] = [];
  const child = new AcpProcess({
    command: "agent",
    args: [],
    cwd: tempDir(),
    env: {},
    platform: "linux",
    spawnImpl: (() => fake) as never,
    onStdoutNoise: (line) => noise.push(line),
  });
  const large = `{"jsonrpc":"2.0","id":1,"result":"${"x".repeat(3 * 1024 * 1024)}"}`;
  const stream = Buffer.from(`${large}\r\nbanner\n{"id":2}\n{"id":3}\n{"id":4}`, "utf8");
  // 64 KB pipe-sized chunks, then a few odd-sized ones around the short lines.
  const sizes = [...Array.from({ length: 48 }, () => 64 * 1024), 7, 1, 13];
  let offset = 0;
  for (const size of sizes) {
    fake.stdout.write(stream.subarray(offset, offset + size));
    offset += size;
  }
  fake.stdout.end(stream.subarray(offset));

  const reader = child.input.getReader();
  let text = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    text += Buffer.from(value).toString("utf8");
  }
  assert.deepEqual(text.split("\n"), [large, '{"id":2}', '{"id":3}', '{"id":4}', ""]);
  assert.deepEqual(noise, ["banner"]);
});

test("an oversized protocol line fails the input stream and closes the agent without an uncaught error", async () => {
  const uncaught: unknown[] = [];
  const onUncaught = (error: unknown) => uncaught.push(error);
  process.on("uncaughtException", onUncaught);
  try {
    // A fake agent without a pid, so closing it signals only this object.
    const fake = Object.assign(new EventEmitter(), {
      pid: undefined,
      exitCode: null as number | null,
      signalCode: null as NodeJS.Signals | null,
      stdout: new PassThrough(),
      stderr: new PassThrough(),
      stdin: new PassThrough(),
      signals: [] as NodeJS.Signals[],
      kill(signal: NodeJS.Signals) {
        fake.signals.push(signal);
        // The agent writes the rest of its line, then dies on TERM.
        setImmediate(() => {
          fake.stdout.write('"}\n{"jsonrpc":"2.0","id":2}\n');
          fake.stdout.end();
          fake.signalCode = signal;
          setImmediate(() => fake.emit("exit", null, signal));
        });
        return true;
      },
    });
    const child = new AcpProcess({
      command: "agent",
      args: [],
      cwd: tempDir(),
      env: {},
      platform: "linux",
      spawnImpl: (() => fake) as never,
    });
    const reader = child.input.getReader();
    const read = reader.read();
    fake.stdout.write(
      Buffer.concat([
        Buffer.from('{"jsonrpc":"2.0","id":1,"result":"'),
        Buffer.alloc(17 * 1024 * 1024, 0x61),
      ]),
    );
    await assert.rejects(read, /oversized protocol line/u);
    const exit = await child.exited;
    assert.equal(exit.signal, "SIGTERM");
    assert.deepEqual(fake.signals, ["SIGTERM"]);
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(uncaught, []);
  } finally {
    process.off("uncaughtException", onUncaught);
  }
});

test(
  "closing a process stops its whole group, including children that ignore TERM",
  { skip: process.platform === "win32" },
  async () => {
    const dir = tempDir();
    const pidFile = path.join(dir, "grandchild.pid");
    const child = new AcpProcess({
      command: process.execPath,
      args: [
        "-e",
        `const {spawn}=require('node:child_process');const c=spawn(process.execPath,['-e',"process.on('SIGTERM',()=>{});setInterval(()=>{},1000)"],{stdio:'ignore'});require('node:fs').writeFileSync(${JSON.stringify(pidFile)},String(c.pid));process.on('SIGTERM',()=>{});setInterval(()=>{},1000);`,
      ],
      cwd: dir,
      env: { PATH: process.env.PATH ?? "" },
    });
    const { readFileSync, existsSync } = await import("node:fs");
    for (let attempt = 0; attempt < 50 && !existsSync(pidFile); attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    const grandchild = Number(readFileSync(pidFile, "utf8"));
    await child.close();
    assert.equal(child.alive, false);
    // A killed process can linger briefly as a zombie until it is reaped; it
    // no longer runs, so treat that state as stopped.
    const stopped = () => {
      try {
        process.kill(grandchild, 0);
      } catch {
        return true;
      }
      try {
        return execFileSync("ps", ["-o", "stat=", "-p", String(grandchild)], { encoding: "utf8" })
          .trim()
          .startsWith("Z");
      } catch {
        return true;
      }
    };
    for (let attempt = 0; attempt < 150 && !stopped(); attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    assert.ok(stopped(), "the grandchild that ignored TERM was killed with its group");
  },
);

test(
  "an agent still running when Aiden exits is killed with the app",
  { skip: process.platform === "win32" },
  async () => {
    const dir = tempDir();
    const script = path.join(dir, "app.mts");
    const processModule = new URL("./process.ts", import.meta.url).href;
    // The app starts an agent that ignores TERM and exits before any async teardown runs.
    writeFileSync(
      script,
      `import { AcpProcess } from ${JSON.stringify(processModule)};
const agent = new AcpProcess({
  command: process.execPath,
  args: ["-e", "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000)"],
  cwd: ${JSON.stringify(dir)},
  env: { PATH: process.env.PATH ?? "" },
});
process.stdout.write(String(agent.pid));
setTimeout(() => process.exit(0), 200);
`,
    );
    const agentPid = Number(
      execFileSync(process.execPath, ["--import", "tsx", script], {
        encoding: "utf8",
        timeout: 30_000,
      }).trim(),
    );
    assert.ok(Number.isSafeInteger(agentPid) && agentPid > 1);
    const running = () => {
      try {
        process.kill(agentPid, 0);
      } catch {
        return false;
      }
      try {
        return !execFileSync("ps", ["-o", "stat=", "-p", String(agentPid)], { encoding: "utf8" })
          .trim()
          .startsWith("Z");
      } catch {
        return false;
      }
    };
    try {
      for (let attempt = 0; attempt < 100 && running(); attempt += 1) {
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      assert.equal(running(), false, "the agent did not outlive the app");
    } finally {
      try {
        process.kill(agentPid, "SIGKILL");
      } catch {
        // Already stopped.
      }
    }
  },
);

function fakeLedgerSystem(
  processes: Record<number, { group: number; command: string; env?: string[] }>,
) {
  const killed: number[] = [];
  const alive = new Set(Object.keys(processes).map(Number));
  const dependencies = {
    isAlive: (pid: number) => alive.has(pid),
    commandOf: async (pid: number) => (alive.has(pid) ? processes[pid]!.command : undefined),
    killGroup: (pgid: number) => {
      killed.push(pgid);
      for (const pid of [...alive])
        if (processes[pid]!.group === pgid && !processes[pid]!.env?.includes("IGNORES_KILL=1"))
          alive.delete(pid);
    },
    groupExists: (pgid: number) => [...alive].some((pid) => processes[pid]!.group === pgid),
    groupMembers: async (pgid: number) =>
      [...alive].filter((pid) => processes[pid]!.group === pgid),
    hasEnvironment: async (pid: number, entry: string) =>
      alive.has(pid) && !!processes[pid]!.env?.includes(entry),
  };
  return { dependencies, killed };
}

const MARKER_A = "a".repeat(32);
const MARKER_B = "b".repeat(32);

test("finished requests to a running agent are not kept alive until it exits", async (t) => {
  setFlagsFromString("--expose-gc");
  const gc = runInNewContext("gc") as () => void;
  const dir = tempDir();
  const { process: agent } = await new FakeLauncher(fakeAgentEnv(dir)).launch("test", dir);
  t.after(() => agent.close());
  const connection = new AcpConnection(agent);

  // The type-check lib predates WeakRef; Node has had it since 14.6.
  const WeakReference = (
    globalThis as unknown as {
      WeakRef: new <T extends object>(target: T) => { deref(): T | undefined };
    }
  ).WeakRef;
  const signals: Array<{ deref(): AbortSignal | undefined }> = [];
  for (let index = 0; index < 20; index += 1) {
    const controller = new AbortController();
    signals.push(new WeakReference(controller.signal));
    await connection.logout(controller.signal);
  }
  for (let round = 0; round < 5; round += 1) {
    await new Promise((resolve) => setImmediate(resolve));
    gc();
  }
  const retained = signals.filter((signal) => signal.deref() !== undefined).length;
  assert.equal(agent.alive, true, "the agent is still running");
  assert.ok(retained <= 1, `${retained} finished requests are still retained by the running agent`);
});

function connectInProcessPair(
  t: test.TestContext,
  options: {
    handlers?: AcpClientHandlers;
    capabilities?: AcpClientCapabilityOptions;
  } = {},
) {
  const fake = Object.assign(new EventEmitter(), {
    pid: undefined,
    exitCode: null as number | null,
    signalCode: null as NodeJS.Signals | null,
    stdout: new PassThrough(),
    stderr: new PassThrough(),
    stdin: new PassThrough(),
    kill(signal: NodeJS.Signals = "SIGTERM") {
      fake.signalCode = signal;
      fake.stdout.end();
      setImmediate(() => fake.emit("exit", null, signal));
      return true;
    },
  });
  const child = new AcpProcess({
    command: "agent",
    args: [],
    cwd: tempDir(),
    env: {},
    platform: "linux",
    spawnImpl: (() => fake) as never,
  });
  const agentStream = ndJsonStream(
    Writable.toWeb(fake.stdout) as WritableStream<Uint8Array>,
    Readable.toWeb(fake.stdin) as ReadableStream<Uint8Array>,
  );
  let advertisedCapabilities:
    | {
        fs?: { readTextFile?: boolean; writeTextFile?: boolean };
        terminal?: boolean;
      }
    | undefined;
  const agentConn = acpAgent()
    .onRequest(methods.agent.initialize, ({ params }) => {
      advertisedCapabilities = params.clientCapabilities;
      return {
        protocolVersion: PROTOCOL_VERSION,
        agentCapabilities: {},
        authMethods: [],
        agentInfo: { name: "test-agent", version: "1" },
      };
    })
    .onRequest(methods.agent.authenticate, () => undefined)
    .onRequest(methods.agent.session.load, () => undefined)
    .onRequest(methods.agent.session.setMode, () => undefined)
    .onRequest(methods.agent.logout, () => undefined)
    .onRequest(methods.agent.session.resume, () => {
      throw new RequestError(-32602, "Unknown session");
    })
    .onRequest(methods.agent.session.prompt, () => {
      throw new RequestError(-32603, "Prompt failed");
    })
    .connect(agentStream);
  t.after(async () => {
    agentConn.close();
    await child.close();
  });
  const connection = new AcpConnection(child, options.handlers, options.capabilities);
  return { connection, agentConn, advertisedCapabilities: () => advertisedCapabilities };
}

test("AcpConnection normalizes empty responses, preserves agentErrorCode, and gates capabilities", async (t) => {
  const { connection, agentConn, advertisedCapabilities } = connectInProcessPair(t, {
    capabilities: { fileSystem: false },
  });

  // Initialize binds the advertised capability bits to the registered handlers.
  const initialized = await connection.initialize();
  assert.equal(initialized.protocolVersion, PROTOCOL_VERSION);
  const advertised = advertisedCapabilities();
  assert.ok(advertised);
  assert.deepEqual(advertised.fs, { readTextFile: false, writeTextFile: false });
  assert.equal(advertised.terminal, false);

  // Empty responses from agent handlers normalize to {}.
  assert.deepEqual(await connection.authenticate("oauth-personal"), {});
  assert.deepEqual(await connection.loadSession("s-1", "/tmp", []), {});
  assert.deepEqual(await connection.setMode("s-1", "yolo"), {});
  assert.deepEqual(await connection.logout(), {});

  // JSON-RPC error codes survive AcpConnection error wrapping, on request() and prompt().
  await assert.rejects(
    () => connection.resumeSession("missing", "/tmp", []),
    (error: unknown) => {
      assert.equal(agentErrorCode(error), -32602);
      return true;
    },
  );
  // prompt() waits out its unref'd 500 ms exit race; hold the test loop open for it.
  const keepAlive = setTimeout(() => {}, 2_000);
  try {
    await assert.rejects(
      () => connection.prompt({ sessionId: "s-1", prompt: [{ type: "text", text: "hi" }] }),
      (error: unknown) => {
        assert.equal(agentErrorCode(error), -32603);
        return true;
      },
    );
  } finally {
    clearTimeout(keepAlive);
  }

  // Unadvertised terminal/* and fs/* requests return JSON-RPC -32601 (Method not found).
  for (const call of [
    () =>
      agentConn.client.request(methods.client.terminal.create, {
        sessionId: "s-1",
        command: "echo",
      }),
    () =>
      agentConn.client.request(methods.client.terminal.output, {
        sessionId: "s-1",
        terminalId: "term-1",
      }),
    () =>
      agentConn.client.request(methods.client.terminal.release, {
        sessionId: "s-1",
        terminalId: "term-1",
      }),
    () =>
      agentConn.client.request(methods.client.terminal.waitForExit, {
        sessionId: "s-1",
        terminalId: "term-1",
      }),
    () =>
      agentConn.client.request(methods.client.terminal.kill, {
        sessionId: "s-1",
        terminalId: "term-1",
      }),
    () =>
      agentConn.client.request(methods.client.fs.readTextFile, {
        sessionId: "s-1",
        path: "/tmp/x",
      }),
    () =>
      agentConn.client.request(methods.client.fs.writeTextFile, {
        sessionId: "s-1",
        path: "/tmp/x",
        content: "new",
      }),
  ]) {
    await assert.rejects(call, (error: unknown) => {
      assert.equal((error as { code?: unknown } | undefined)?.code, -32601);
      return true;
    });
  }
});

test("AcpConnection registers fs/* only when file access is advertised and handled", async (t) => {
  const calls: string[] = [];
  const handlers: AcpClientHandlers = {
    onUpdate() {},
    async onPermission() {
      return { outcome: { outcome: "cancelled" } };
    },
    async readTextFile(request) {
      calls.push(`read:${request.path}`);
      return { content: "hello" };
    },
    async writeTextFile(request) {
      calls.push(`write:${request.path}`);
      return {};
    },
  };

  // Advertised + handled: initialize advertises fs and handlers receive requests.
  const enabled = connectInProcessPair(t, {
    handlers,
    capabilities: { fileSystem: true },
  });
  await enabled.connection.initialize();
  const advertised = enabled.advertisedCapabilities();
  assert.ok(advertised);
  assert.deepEqual(advertised.fs, { readTextFile: true, writeTextFile: true });
  assert.equal(advertised.terminal, false);
  assert.deepEqual(
    await enabled.agentConn.client.request(methods.client.fs.readTextFile, {
      sessionId: "s-1",
      path: "/tmp/x",
    }),
    { content: "hello" },
  );
  await enabled.agentConn.client.request(methods.client.fs.writeTextFile, {
    sessionId: "s-1",
    path: "/tmp/x",
    content: "new",
  });
  assert.deepEqual(calls, ["read:/tmp/x", "write:/tmp/x"]);

  // Advertised without a handler: still no handler registration, so method-not-found.
  const unhandled = connectInProcessPair(t, {
    capabilities: { fileSystem: true },
  });
  await assert.rejects(
    () =>
      unhandled.agentConn.client.request(methods.client.fs.readTextFile, {
        sessionId: "s-1",
        path: "/tmp/x",
      }),
    (error: unknown) => {
      assert.equal((error as { code?: unknown } | undefined)?.code, -32601);
      return true;
    },
  );
});

test("the pid ledger only stops survivors still running the recorded binary", async () => {
  const file = path.join(tempDir(), "processes.json");
  const { dependencies, killed } = fakeLedgerSystem({
    10: { group: 10, command: "/runtime/agy_acp_server.par --uid=" },
    20: { group: 20, command: "/usr/bin/unrelated" },
  });
  const ledger = new AcpPidLedger(file, dependencies);
  ledger.record(10, "/runtime/agy_acp_server.par");
  ledger.record(20, "/runtime/agy_acp_server.par");
  ledger.record(30, "/runtime/agy_acp_server.par");
  ledger.release(30);
  ledger.record(30, "/runtime/agy_acp_server.par");
  await ledger.flush();

  const reopened = new AcpPidLedger(file, dependencies);
  assert.equal(await reopened.sweep(), 1);
  assert.deepEqual(killed, [10]);
  assert.deepEqual(reopened.snapshot(), []);
});

test("the pid ledger stops tools an agent left behind when the agent itself is gone", async () => {
  const file = path.join(tempDir(), "processes.json");
  const { dependencies, killed } = fakeLedgerSystem({
    // The agent (pid 10) died with Aiden; its shell tool and a dev server kept running.
    11: { group: 10, command: "/bin/zsh -c npm run dev" },
    12: { group: 10, command: "node server.js", env: [`AIDEN_ACP_RUN=${MARKER_A}`] },
    // The agent's own helper, recognised by its runtime directory.
    21: { group: 20, command: "/runtime/helpers/indexer --watch" },
    // Group 30 ended and its id now belongs to an unrelated program's children.
    31: { group: 30, command: "/usr/libexec/unrelated-worker", env: [`AIDEN_ACP_RUN=${MARKER_B}`] },
  });
  const ledger = new AcpPidLedger(file, dependencies);
  ledger.record(10, "/runtime/agy_acp_server.par", MARKER_A);
  ledger.record(20, "/runtime/agy_acp_server.par");
  ledger.record(30, "/runtime/agy_acp_server.par", MARKER_A);
  await ledger.flush();

  const reopened = new AcpPidLedger(file, dependencies);
  assert.equal(await reopened.sweep(), 2);
  assert.deepEqual(killed, [10, 20]);
  assert.equal(dependencies.groupExists(10), false, "the tools went with their group");
  assert.equal(dependencies.groupExists(30), true, "a recycled group id is left alone");
  assert.deepEqual(reopened.snapshot(), []);
});

test("the pid ledger keeps a group that outlived the kill for the next sweep", async () => {
  const file = path.join(tempDir(), "processes.json");
  const { dependencies } = fakeLedgerSystem({
    11: {
      group: 10,
      command: "node server.js",
      env: [`AIDEN_ACP_RUN=${MARKER_A}`, "IGNORES_KILL=1"],
    },
  });
  const ledger = new AcpPidLedger(file, dependencies);
  ledger.record(10, "/runtime/agy_acp_server.par", MARKER_A);
  await ledger.flush();
  const reopened = new AcpPidLedger(file, dependencies);
  assert.equal(await reopened.sweep(), 1);
  assert.deepEqual(
    reopened.snapshot().map((entry) => entry.pid),
    [10],
  );
  assert.equal(new AcpPidLedger(file, dependencies).snapshot()[0]?.marker, MARKER_A);
});

test(
  "a crash sweep stops a real tool process whose agent already exited",
  { skip: process.platform === "win32" },
  async () => {
    const dir = tempDir();
    const pidFile = path.join(dir, "tool.pid");
    const marker = "c".repeat(32);
    const { spawn } = await import("node:child_process");
    const { existsSync, readFileSync } = await import("node:fs");
    // The agent starts a long-running tool in its own group, then exits as if
    // Aiden had crashed underneath it.
    const agent = spawn(
      process.execPath,
      [
        "-e",
        `const {spawn}=require('node:child_process');const c=spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{stdio:'ignore'});require('node:fs').writeFileSync(${JSON.stringify(pidFile)},String(c.pid));process.exit(0);`,
      ],
      {
        detached: true,
        stdio: "ignore",
        env: { PATH: process.env.PATH ?? "", AIDEN_ACP_RUN: marker },
      },
    );
    const agentPid = agent.pid!;
    await new Promise((resolve) => agent.once("exit", resolve));
    for (let attempt = 0; attempt < 50 && !existsSync(pidFile); attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    const tool = Number(readFileSync(pidFile, "utf8"));
    const running = () => {
      try {
        process.kill(tool, 0);
      } catch {
        return false;
      }
      try {
        return !execFileSync("ps", ["-o", "stat=", "-p", String(tool)], { encoding: "utf8" })
          .trim()
          .startsWith("Z");
      } catch {
        return false;
      }
    };
    try {
      assert.ok(running(), "the tool outlived its agent");
      const file = path.join(dir, "processes.json");
      const ledger = new AcpPidLedger(file);
      ledger.record(agentPid, "/nonexistent/runtime/agent", marker);
      await ledger.flush();
      assert.equal(await new AcpPidLedger(file).sweep(), 1);
      for (let attempt = 0; attempt < 100 && running(); attempt += 1) {
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      assert.equal(running(), false, "the orphaned tool was stopped with its group");
    } finally {
      try {
        process.kill(tool, "SIGKILL");
      } catch {
        // Already stopped.
      }
    }
  },
);

test("session records persist, expire, and ignore corrupt files", async () => {
  const dir = tempDir();
  const file = path.join(dir, "sessions.json");
  let now = 1_000;
  const store = new AcpSessionStore(file, () => now);
  store.save({ chatId: "c", sessionId: "s", cwd: "/w", messageCount: 2, historyFingerprint: "f" });
  await store.flush();
  assert.equal(new AcpSessionStore(file, () => now).get("c")?.sessionId, "s");
  now += 31 * 24 * 60 * 60 * 1000;
  assert.equal(new AcpSessionStore(file, () => now).get("c"), undefined);
  writeFileSync(file, "{not json");
  assert.equal(new AcpSessionStore(file).get("c"), undefined);
});

test("schema sanitizing keeps the callable subset and drops unknown keywords", () => {
  const schema = sanitizeSchema({
    type: "object",
    properties: { name: { type: "string", minLength: 1, $id: "x", patternProperties: {} } },
    required: ["name"],
    $schema: "draft",
  });
  assert.deepEqual(schema, {
    type: "object",
    required: ["name"],
    properties: { name: { type: "string", minLength: 1 } },
  });
});

interface JsonSchema {
  properties?: Record<string, JsonSchema>;
  anyOf?: JsonSchema[];
  oneOf?: JsonSchema[];
  allOf?: JsonSchema[];
  enum?: unknown[];
  const?: unknown;
  items?: JsonSchema;
  additionalProperties?: unknown;
  required?: string[];
  [key: string]: unknown;
}

/** The values a sanitized schema lets the agent choose: each variant's enum, flattened. */
const advertisedValues = (schema: JsonSchema | undefined): unknown[] =>
  (schema?.anyOf ?? [schema]).flatMap((variant: JsonSchema | undefined) => variant?.enum ?? []);

/** Every object node of a schema, so each one's `required` can be checked against its `properties`. */
function objectNodes(schema: unknown, found: JsonSchema[] = []): JsonSchema[] {
  if (!schema || typeof schema !== "object") return found;
  const node = schema as JsonSchema;
  if (node.properties) found.push(node);
  for (const child of [
    ...Object.values(node.properties ?? {}),
    node.items,
    node.additionalProperties,
    ...(node.anyOf ?? []),
    ...(node.oneOf ?? []),
    ...(node.allOf ?? []),
  ]) {
    objectNodes(child, found);
  }
  return found;
}

test("schema sanitizing keeps literal values, so bridged tools advertise the arguments they accept", () => {
  const todo = createTodoExtensionRuntime({ tasks: [], nextId: 1 }).extension.tools![0]!;
  const original = todo.parameters as JsonSchema;
  const sanitized = sanitizeSchema(todo.parameters)!;
  const sanitizedProperties = sanitized.properties as Record<string, JsonSchema>;
  for (const property of ["action", "status"]) {
    const literals = original.properties![property]!.anyOf!.map(
      (variant: JsonSchema) => variant.const,
    );
    assert.deepEqual(advertisedValues(sanitizedProperties[property]), literals, property);
  }
  for (const action of advertisedValues(sanitizedProperties.action)) {
    assert.equal(Value.Check(todo.parameters, { action }), true, `${String(action)} is accepted`);
  }

  const deviceOpen = createDeviceAgentTools({
    chatId: "chat-1",
    signal: new AbortController().signal,
    supportsImages: true,
    port: {} as never,
  }).find((tool) => tool.name === "device_open")!;
  const platforms = advertisedValues(
    (sanitizeSchema(deviceOpen.parameters)!.properties as Record<string, JsonSchema>).platform,
  );
  assert.deepEqual(platforms, ["ios", "android"]);
  for (const platform of platforms)
    assert.equal(Value.Check(deviceOpen.parameters, { platform }), true);

  // Object variants told apart only by a literal `kind` keep it.
  const target = sanitizeSchema(
    Type.Union([
      Type.Object({ kind: Type.Literal("url"), url: Type.String() }),
      Type.Object({ kind: Type.Literal("environment-port"), port: Type.Integer() }),
    ]),
  )!;
  assert.deepEqual(
    (target.anyOf as JsonSchema[]).map((variant) => variant.properties!.kind!.enum),
    [["url"], ["environment-port"]],
  );
});

test("schema sanitizing never requires a property it does not describe", () => {
  const sanitized = sanitizeSchema(Type.Object({ payload: Type.Unknown(), name: Type.String() }))!;
  const todo = createTodoExtensionRuntime({ tasks: [], nextId: 1 }).extension.tools![0]!;
  for (const node of [...objectNodes(sanitized), ...objectNodes(sanitizeSchema(todo.parameters))]) {
    for (const name of (node.required ?? []) as string[]) {
      assert.ok(
        Object.prototype.hasOwnProperty.call(node.properties, name),
        `${name} is required and described`,
      );
    }
  }
  assert.deepEqual((sanitized.required as string[]).sort(), ["name", "payload"]);
});

test("the tool bridge's port is Aiden's own while it listens", async () => {
  const bridge = new AcpMcpBridge({ tools: [], onCall: async () => ({ content: [] }) });
  const port = Number(new URL(((await bridge.start()) as { url: string }).url).port);
  assert.equal(aidenLoopbackPorts.has(port), true);
  await bridge.close();
  assert.equal(aidenLoopbackPorts.has(port), false);
});

test("the tool bridge requires its bearer token and validates arguments against the original schema", async () => {
  const calls: unknown[] = [];
  const bridge = new AcpMcpBridge({
    tools: [
      { name: "lookup", description: "d", parameters: Type.Object({ value: Type.String() }) },
    ],
    onCall: async (invocation) => {
      calls.push(invocation);
      return { content: [{ type: "text", text: "ok" }] };
    },
  });
  const descriptor = await bridge.start();
  assert.equal((descriptor as { type?: string }).type, "http");
  const url = (descriptor as { url: string }).url;
  const auth = (descriptor as { headers: Array<{ value: string }> }).headers[0]!.value;
  const unauthenticated = await fetch(url, { method: "POST", body: "{}" });
  assert.equal(unauthenticated.status, 401);

  const call = async (args: unknown) => {
    const response = await fetch(url, {
      method: "POST",
      headers: {
        authorization: auth,
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name: "aiden_lookup", arguments: args },
      }),
    });
    return response.text();
  };
  assert.match(await call({ value: 3 }), /do not match/u);
  assert.equal(calls.length, 0);
  assert.match(await call({ value: "x" }), /"ok"/u);
  assert.equal(calls.length, 1);
  bridge.setTools([]);
  assert.match(await call({ value: "x" }), /not available/u);
  await bridge.close();
});

test("the tool bridge returns application/json responses and does not abort on normal completion", async (t) => {
  let observedSignal: AbortSignal | undefined;
  const bridge = new AcpMcpBridge({
    tools: [
      { name: "lookup", description: "d", parameters: Type.Object({ value: Type.String() }) },
    ],
    onCall: async (_invocation, signal) => {
      observedSignal = signal;
      return { content: [{ type: "text", text: "ok" }] };
    },
  });
  const descriptor = (await bridge.start()) as {
    url: string;
    headers: Array<{ value: string }>;
  };
  t.after(() => bridge.close());
  const auth = descriptor.headers[0]!.value;

  const postJson = async (payload: Record<string, unknown>) => {
    const response = await fetch(descriptor.url, {
      method: "POST",
      headers: {
        authorization: auth,
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: JSON.stringify(payload),
    });
    assert.equal(response.status, 200);
    assert.match(response.headers.get("content-type") ?? "", /^application\/json\b/u);
    return (await response.json()) as { jsonrpc: string; result?: unknown };
  };

  const init = await postJson({
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: {
      protocolVersion: "2025-03-26",
      capabilities: {},
      clientInfo: { name: "test", version: "1.0.0" },
    },
  });
  assert.equal(init.jsonrpc, "2.0");

  const listed = await postJson({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} });
  assert.equal(listed.jsonrpc, "2.0");

  const called = await postJson({
    jsonrpc: "2.0",
    id: 3,
    method: "tools/call",
    params: { name: "aiden_lookup", arguments: { value: "x" } },
  });
  assert.equal(called.jsonrpc, "2.0");
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.ok(observedSignal, "onCall receives an AbortSignal");
  assert.equal(observedSignal.aborted, false, "normal completion must not abort the signal");
});

test("the tool bridge aborts onCall on client disconnect and ignores closed responses", async (t) => {
  let started!: () => void;
  const callStarted = new Promise<void>((resolve) => {
    started = resolve;
  });
  let aborted!: () => void;
  const callAborted = new Promise<void>((resolve) => {
    aborted = resolve;
  });
  let observedSignal: AbortSignal | undefined;

  const bridge = new AcpMcpBridge({
    tools: [{ name: "slow", description: "d", parameters: Type.Object({ value: Type.String() }) }],
    onCall: (_invocation, signal) =>
      new Promise((resolve) => {
        observedSignal = signal;
        started();
        signal?.addEventListener(
          "abort",
          () => {
            aborted();
            resolve({ content: [{ type: "text", text: "cancelled" }], isError: true });
          },
          { once: true },
        );
      }),
  });
  const descriptor = (await bridge.start()) as {
    url: string;
    headers: Array<{ value: string }>;
  };
  t.after(() => bridge.close());
  const auth = descriptor.headers[0]!.value;

  const controller = new AbortController();
  const pending = fetch(descriptor.url, {
    method: "POST",
    headers: {
      authorization: auth,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
    },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "tools/call",
      params: { name: "aiden_slow", arguments: { value: "wait" } },
    }),
    signal: controller.signal,
  }).catch(() => {});

  await callStarted;
  assert.equal(observedSignal?.aborted, false);
  controller.abort();
  await Promise.all([callAborted, pending]);
  assert.equal(observedSignal?.aborted, true);

  // Drop a connection mid-body so the response closes before handle() writes a reply.
  await new Promise<void>((resolve) => {
    const req = httpRequest(descriptor.url, {
      method: "POST",
      headers: {
        authorization: auth,
        "content-type": "application/json",
        "content-length": "128",
      },
    });
    req.on("error", () => resolve());
    req.on("close", () => resolve());
    req.write('{"jsonrpc":"2.0"');
    setTimeout(() => req.destroy(), 20);
  });

  // The bridge stays healthy and serves subsequent JSON requests.
  const followUp = await fetch(descriptor.url, {
    method: "POST",
    headers: {
      authorization: auth,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
    },
    body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} }),
  });
  assert.equal(followUp.status, 200);
  assert.match(followUp.headers.get("content-type") ?? "", /^application\/json\b/u);
});

test("extractStderrCrashCause prioritizes panic, OOM, fatal headers, and error lines over stack frames", () => {
  const goPanic = [
    "I1006 agent starting",
    "panic: runtime error: invalid memory address or nil pointer dereference",
    "[signal SIGSEGV: segmentation violation code=0x1 addr=0x0 pc=0x104a]",
    "",
    "goroutine 1 [running]:",
    "main.handlePrompt(0x1400012345)",
    "\t/app/cmd/agent/main.go:88 +0x1c",
  ].join("\n");
  assert.equal(
    extractStderrCrashCause(goPanic),
    "panic: runtime error: invalid memory address or nil pointer dereference",
  );

  const goOom = [
    "runtime: out of memory: cannot allocate 67108864-byte block (268435456 in use)",
    "fatal error: runtime: out of memory",
    "",
    "runtime stack:",
    "runtime.throw({0x104a1b2c0?, 0x16?})",
    "\t/usr/local/go/src/runtime/panic.go:1023 +0x5c",
  ].join("\n");
  assert.equal(extractStderrCrashCause(goOom), "fatal error: runtime: out of memory");

  const nodeFatal = [
    "<--- Last few GCs --->",
    "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory",
    " 1: 0x104a1b2c0 node::Abort()",
  ].join("\n");
  assert.equal(
    extractStderrCrashCause(nodeFatal),
    "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory",
  );

  const pythonFatal = [
    "Fatal Python error: Segmentation fault",
    "Current thread 0x00000001 (most recent call first):",
    '  File "/app/agent.py", line 42 in run',
  ].join("\n");
  assert.equal(extractStderrCrashCause(pythonFatal), "Fatal Python error: Segmentation fault");

  const signalOnly = [
    "SIGSEGV: segmentation violation",
    "PC=0x104a m=0 sigcode=1",
    "goroutine 0 [idle]:",
  ].join("\n");
  assert.equal(extractStderrCrashCause(signalOnly), "SIGSEGV: segmentation violation");

  const jsError = [
    "Error: connect ECONNREFUSED 127.0.0.1:8080",
    "    at TCPConnectWrap.afterConnect [as oncomplete] (node:net:1605:16)",
  ].join("\n");
  assert.equal(extractStderrCrashCause(jsError), "Error: connect ECONNREFUSED 127.0.0.1:8080");

  assert.equal(
    extractStderrCrashCause("first line\n   second   line\twith   spaces  "),
    "second line with spaces",
  );
  assert.equal(extractStderrCrashCause(""), undefined);
  assert.equal(extractStderrCrashCause("   \n\t\r\n  "), undefined);
  assert.equal(extractStderrCrashCause("\x1b[31m   \x1b[0m\n"), undefined);
});

test("extractStderrCrashCause redacts secrets, URLs, and ANSI before bounding to 300 code points", (t) => {
  const group = "test:acp-stderr-crash-cause-opaque";
  const opaque = "opaque-crash-secret-token-8821";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaque]);

  const raw = [
    `\x1b[31mError: proxy failed at https://user:pw@proxy.internal/v1?token=qs123 Bearer super_secret_token_9999 ${opaque}\x1b[0m`,
    "    at main (/app/index.js:12:3)",
  ].join("\n");
  const cause = extractStderrCrashCause(raw);
  assert.ok(cause);
  assert.equal(cause.includes("\x1b["), false);
  assert.doesNotMatch(
    cause,
    /proxy\.internal|user:pw|qs123|super_secret_token_9999|opaque-crash-secret-token-8821/u,
  );
  assert.ok(cause.includes("[redacted]"));

  // A secret straddling the 300-code-point boundary is redacted before truncation.
  const longWithBoundarySecret = `Error: ${"a".repeat(285)} Bearer boundary_secret_value_1234567890 trailing`;
  const bounded = extractStderrCrashCause(longWithBoundarySecret);
  assert.ok(bounded);
  assert.ok([...bounded].length <= MAX_STDERR_CAUSE_CODE_POINTS);
  assert.ok(bounded.endsWith("…"));
  assert.doesNotMatch(bounded, /boundary_secret/u);

  // Astral code points are counted as single code points and never split.
  const emojiLine = `Error: ${"🚀".repeat(310)}`;
  const boundedEmoji = extractStderrCrashCause(emojiLine);
  assert.ok(boundedEmoji);
  assert.equal([...boundedEmoji].length, MAX_STDERR_CAUSE_CODE_POINTS);
  assert.ok(boundedEmoji.endsWith("…"));
});

test("AcpConnection appends prioritized redacted stderr cause on process_exit and omits it when stderr is empty", async (t) => {
  const group = "test:acp-connection-exit-cause";
  const opaque = "conn-exit-opaque-secret-3317";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaque]);

  const runCrash = async (stderrScript: string, exitCode = 2) => {
    const child = new AcpProcess({
      command: process.execPath,
      args: ["-e", `${stderrScript} process.exit(${exitCode});`],
      cwd: tempDir(),
      env: { PATH: process.env.PATH ?? "" },
    });
    const connection = new AcpConnection(child);
    let caught: unknown;
    try {
      await connection.initialize();
    } catch (error) {
      caught = error;
    }
    assert.ok(caught instanceof AcpHarnessError);
    assert.equal(caught.code, "process_exit");
    return caught.message;
  };

  const emptyMessage = await runCrash("", 1);
  assert.equal(emptyMessage, "The agent stopped unexpectedly (code 1).");

  const panicMessage = await runCrash(
    `process.stderr.write(${JSON.stringify(
      `\x1b[31mpanic: boom at https://u:p@secret.example/x Bearer tok_12345678 ${opaque}\x1b[0m\ngoroutine 1 [running]:\nmain.main()\n\t/app/main.go:10 +0x1\n`,
    )});`,
    2,
  );
  assert.ok(panicMessage.startsWith("The agent stopped unexpectedly (code 2). panic: boom"));
  assert.equal(panicMessage.includes("\x1b["), false);
  assert.doesNotMatch(
    panicMessage,
    /goroutine 1|secret\.example|tok_12345678|conn-exit-opaque-secret-3317/u,
  );

  const oomMessage = await runCrash(
    `process.stderr.write(${JSON.stringify(
      "fatal error: runtime: out of memory\nruntime stack:\nruntime.throw()\n",
    )});`,
    2,
  );
  assert.equal(
    oomMessage,
    "The agent stopped unexpectedly (code 2). fatal error: runtime: out of memory",
  );
});
