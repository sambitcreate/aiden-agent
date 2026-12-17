import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import * as fs from "node:fs/promises";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  OPENCODE_PTY_BINARY_PINS,
  OPENCODE_PTY_EXECUTABLE,
  OPENCODE_PTY_HANDOFF_TTL_MS,
  OPENCODE_PTY_MACOS_SIGNING_REQUIREMENT,
  OPENCODE_PTY_MACOS_SIGNING_TEAM_ID,
  OPENCODE_PTY_PROTOCOL_VERSION,
  OpencodePtyDaemon,
  OpencodePtyDaemonError,
  verifyOpencodePtyBinary,
  verifyOpencodePtyHostArch,
} from "./opencode-pty-daemon.js";

const VENDORED_BINARY = path.resolve(process.cwd(), "build", "native", "opencode-pty");

async function hasVendoredBinary(): Promise<boolean> {
  try {
    await fs.access(VENDORED_BINARY);
    return true;
  } catch {
    return false;
  }
}

async function httpGet(url: string): Promise<string> {
  return await new Promise<string>((resolve, reject) => {
    http
      .get(url, (res) => {
        let body = "";
        res.setEncoding("utf8");
        res.on("data", (chunk) => {
          body += chunk;
        });
        res.on("end", () => resolve(body));
      })
      .on("error", reject);
  });
}

async function waitFor<T>(
  check: () => Promise<T | undefined>,
  timeoutMs = 5_000,
  intervalMs = 50,
): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  let lastError: unknown;
  while (Date.now() < deadline) {
    try {
      const value = await check();
      if (value !== undefined) return value;
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, intervalMs));
  }
  throw lastError instanceof Error ? lastError : new Error("Timed out waiting for condition");
}

test("runtime opencode-pty pins match scripts/opencode-pty-pins.mjs and resources/terminal/opencode-pty-artifact.json", async () => {
  const pins = (await import(
    new URL("../../scripts/opencode-pty-pins.mjs", import.meta.url).href
  )) as {
    readonly OPENCODE_PTY_EXECUTABLE: string;
    readonly OPENCODE_PTY_PROTOCOL_VERSION: number;
    readonly OPENCODE_PTY_TARGETS: Readonly<
      Record<string, { readonly binarySha256: string; readonly binaryBytes: number }>
    >;
    readonly assertOpencodePtyArtifactManifest: (manifest: unknown) => unknown;
  };
  const signingPins = (await import(
    new URL("../../scripts/computer-use-signing-pins.mjs", import.meta.url).href
  )) as { readonly AIDEN_SIGNING_TEAM_ID: string };

  const manifestPath = path.resolve(
    process.cwd(),
    "resources",
    "terminal",
    "opencode-pty-artifact.json",
  );
  const manifest = JSON.parse(await fs.readFile(manifestPath, "utf8")) as unknown;
  pins.assertOpencodePtyArtifactManifest(manifest);

  assert.equal(OPENCODE_PTY_EXECUTABLE, pins.OPENCODE_PTY_EXECUTABLE);
  assert.equal(OPENCODE_PTY_PROTOCOL_VERSION, pins.OPENCODE_PTY_PROTOCOL_VERSION);
  assert.equal(OPENCODE_PTY_MACOS_SIGNING_TEAM_ID, signingPins.AIDEN_SIGNING_TEAM_ID);
  assert.deepEqual(
    Object.keys(OPENCODE_PTY_BINARY_PINS).sort(),
    Object.keys(pins.OPENCODE_PTY_TARGETS).sort(),
  );
  for (const [key, expected] of Object.entries(pins.OPENCODE_PTY_TARGETS)) {
    assert.deepEqual(OPENCODE_PTY_BINARY_PINS[key], {
      sha256: expected.binarySha256,
      bytes: expected.binaryBytes,
    });
  }
});

test("verifyOpencodePtyBinary rejects missing, tampered, non-executable, and wrong-arch binaries", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-bin-test-"));
  try {
    await assert.rejects(
      () => verifyOpencodePtyBinary(path.join(dir, "missing")),
      (error: unknown) => error instanceof OpencodePtyDaemonError && error.kind === "binary",
    );

    // Valid ELF header for x64 (0x3e) but tampered contents -> checksum mismatch.
    const fakeElf = path.join(dir, "fake-elf");
    const elfHeader = Buffer.alloc(64);
    elfHeader.writeUInt32BE(0x7f454c46, 0);
    elfHeader.writeUInt16LE(0x3e, 18);
    await fs.writeFile(fakeElf, elfHeader, { mode: 0o755 });

    assert.equal(verifyOpencodePtyHostArch(fakeElf, "linux", "x64"), true);
    assert.equal(verifyOpencodePtyHostArch(fakeElf, "linux", "arm64"), false);
    assert.equal(verifyOpencodePtyHostArch(fakeElf, "darwin", "x64"), false);

    await assert.rejects(
      () => verifyOpencodePtyBinary(fakeElf, { platform: "linux", arch: "x64" }),
      (error: unknown) =>
        error instanceof OpencodePtyDaemonError &&
        error.kind === "binary" &&
        /checksum mismatch/u.test(error.message),
    );

    // Non-executable file is rejected.
    await fs.chmod(fakeElf, 0o644);
    await assert.rejects(
      () => verifyOpencodePtyBinary(fakeElf, { platform: "linux", arch: "x64" }),
      (error: unknown) =>
        error instanceof OpencodePtyDaemonError &&
        error.kind === "binary" &&
        /not executable/u.test(error.message),
    );

    // Packaged macOS verification enforces Aiden's exact Team ID + identifier requirement.
    const fakeMachO = path.join(dir, "fake-macho");
    const machoHeader = Buffer.alloc(64);
    machoHeader.writeUInt32LE(0xfeedfacf, 0);
    machoHeader.writeUInt32LE(0x0100000c, 4); // arm64
    await fs.writeFile(fakeMachO, machoHeader, { mode: 0o755 });

    const calls: Array<{ file: string; args: readonly string[] }> = [];
    const verified = await verifyOpencodePtyBinary(fakeMachO, {
      platform: "darwin",
      arch: "arm64",
      isPackaged: true,
      executeCodesign: async (file, args) => {
        calls.push({ file, args });
      },
    });
    assert.equal(verified, fakeMachO);
    assert.equal(calls.length, 1);
    assert.equal(calls[0]?.file, "/usr/bin/codesign");
    assert.ok(calls[0]?.args.includes(`-R=${OPENCODE_PTY_MACOS_SIGNING_REQUIREMENT}`));

    await assert.rejects(
      () =>
        verifyOpencodePtyBinary(fakeMachO, {
          platform: "darwin",
          arch: "arm64",
          isPackaged: true,
          executeCodesign: async () => {
            throw new Error("code failed to satisfy specified code requirement(s)");
          },
        }),
      (error: unknown) =>
        error instanceof OpencodePtyDaemonError &&
        error.kind === "binary" &&
        /codesign verification/u.test(error.message),
    );
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("expired and malformed handoff descriptors are deleted immediately and ignored", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-handoff-expired-"));
  try {
    const handoffPath = path.join(root, "handoff.json");

    // Expired descriptor.
    await fs.writeFile(
      handoffPath,
      JSON.stringify({
        version: 1,
        directory: path.join(root, "old-instance"),
        instanceId: "inst-1",
        ticket: "ticket-1",
        expiresAt: Date.now() - 1_000,
      }),
      { mode: 0o600 },
    );
    const daemon1 = new OpencodePtyDaemon({ runtimeRoot: root });
    assert.equal(await daemon1.adoptHandoffIfPresent(), false);
    await assert.rejects(() => fs.access(handoffPath));

    // Malformed descriptor.
    await fs.writeFile(handoffPath, "{not-valid-json", { mode: 0o600 });
    const daemon2 = new OpencodePtyDaemon({ runtimeRoot: root });
    assert.equal(await daemon2.adoptHandoffIfPresent(), false);
    await assert.rejects(() => fs.access(handoffPath));

    // Insecure permissions (0644) on handoff.json are rejected and deleted.
    await fs.writeFile(
      handoffPath,
      JSON.stringify({
        version: 1,
        directory: path.join(root, "inst-insecure"),
        instanceId: "inst-insecure",
        ticket: "ticket-insecure",
        expiresAt: Date.now() + 60_000,
      }),
      { mode: 0o644 },
    );
    await fs.chmod(handoffPath, 0o644);
    const daemon3 = new OpencodePtyDaemon({ runtimeRoot: root });
    assert.equal(await daemon3.adoptHandoffIfPresent(), false);
    await assert.rejects(() => fs.access(handoffPath));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

/**
 * Protocol-faithful opencode-pty v9 fake daemon script spawned as a real
 * detached OS child process. Exercises length-prefixed JSON + binary output
 * frames, real Unix domain sockets, 0700/0600 permissions, 120s handoff
 * tickets, live child process survival across restart handoff, and orphan
 * reaping in every CI run regardless of whether build/native/opencode-pty is
 * vendored.
 */
const FAKE_PROTOCOL_DAEMON_SOURCE = String.raw`
const { spawn } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const net = require("node:net");
const path = require("node:path");

const argv = process.argv.slice(2);
function argValue(flag) {
  const idx = argv.indexOf(flag);
  return idx >= 0 ? argv[idx + 1] : undefined;
}
const runtimeRoot = argValue("--runtime-dir");
const runtimeName = argValue("--name");
const ignoreShutdown = process.env.FAKE_DAEMON_IGNORE_SHUTDOWN === "1";
const failPingFile = process.env.FAKE_DAEMON_FAIL_PING_ONCE_FILE || "";
const dropOwnerFile = process.env.FAKE_DAEMON_DROP_OWNER_FILE || "";
const daemonDir = path.join(runtimeRoot, runtimeName);
fs.mkdirSync(daemonDir, { recursive: true, mode: 0o700 });
fs.chmodSync(daemonDir, 0o700);

const instanceId = crypto.randomBytes(12).toString("hex");
const token = crypto.randomBytes(16).toString("hex");
const socketDir = path.join(
  "/tmp",
  "aiden-fake-pty-" + (typeof process.getuid === "function" ? process.getuid() : "0"),
);
fs.mkdirSync(socketDir, { recursive: true, mode: 0o700 });
fs.chmodSync(socketDir, 0o700);
const socketPath = path.join(socketDir, instanceId.slice(0, 16) + ".sock");
const servicePath = path.join(daemonDir, "service.json");

let nextPtyId = 1;
let ownerSocket = null;
let pendingTicket = null;
let shuttingDown = false;
const ptys = new Map();

function encodeFrame(obj) {
  const payload = Buffer.from(JSON.stringify(obj), "utf8");
  const out = Buffer.allocUnsafe(payload.length + 4);
  out.writeUInt32BE(payload.length, 0);
  payload.copy(out, 4);
  return out;
}

function encodeBinaryOutput(start, end, data) {
  const payload = Buffer.allocUnsafe(17 + data.length);
  payload[0] = 0;
  payload.writeBigUInt64BE(BigInt(start), 1);
  payload.writeBigUInt64BE(BigInt(end), 9);
  data.copy(payload, 17);
  const out = Buffer.allocUnsafe(payload.length + 4);
  out.writeUInt32BE(payload.length, 0);
  payload.copy(out, 4);
  return out;
}

function infoOf(entry) {
  return {
    id: entry.id,
    mode: "pty",
    pid: entry.child.pid,
    command: entry.command,
    cwd: entry.cwd,
    group_id: entry.groupId,
    lifecycle: entry.lifecycle,
    output_head: 0,
    output_tail: entry.output.length,
    started_at: entry.startedAt,
    pty: {
      title: entry.title,
      user_title: null,
      foreground_process: null,
      cols: entry.cols,
      rows: entry.rows,
    },
  };
}

function stopAllAndExit() {
  if (shuttingDown) return;
  shuttingDown = true;
  for (const entry of ptys.values()) {
    try {
      entry.child.kill("SIGTERM");
    } catch {}
  }
  server.close(() => {
    try { fs.unlinkSync(socketPath); } catch {}
    try { fs.unlinkSync(servicePath); } catch {}
    process.exit(0);
  });
  setTimeout(() => {
    for (const entry of ptys.values()) {
      try { entry.child.kill("SIGKILL"); } catch {}
    }
    process.exit(0);
  }, 150).unref();
}

process.on("SIGTERM", () => {
  if (ignoreShutdown) return;
  stopAllAndExit();
});

const server = net.createServer((socket) => {
  let pending = Buffer.alloc(0);
  socket.on("data", (chunk) => {
    pending = pending.length === 0 ? chunk : Buffer.concat([pending, chunk]);
    while (pending.length >= 4) {
      const len = pending.readUInt32BE(0);
      if (pending.length < len + 4) break;
      const frame = pending.subarray(4, len + 4);
      pending = pending.subarray(len + 4);
      let envelope;
      try {
        envelope = JSON.parse(frame.toString("utf8"));
      } catch {
        socket.write(encodeFrame({ type: "error", message: "invalid json" }));
        return;
      }
      if (envelope.token !== token) {
        socket.write(encodeFrame({ type: "error", message: "authentication failed" }));
        return;
      }
      const req = envelope.request || {};
      if (req.op === "ping") {
        if (failPingFile && fs.existsSync(failPingFile)) {
          try { fs.unlinkSync(failPingFile); } catch {}
          socket.destroy();
          return;
        }
        socket.write(encodeFrame({
          type: "pong",
          instance_id: instanceId,
          pid: process.pid,
          protocol: 9,
        }));
      } else if (req.op === "own") {
        if (req.instance_id !== instanceId) {
          socket.write(encodeFrame({ type: "error", message: "instance mismatch" }));
          return;
        }
        if (pendingTicket !== null) {
          if (req.ticket !== pendingTicket) {
            socket.write(encodeFrame({ type: "error", message: "invalid handoff ticket" }));
            return;
          }
          pendingTicket = null;
        } else if (ownerSocket && ownerSocket !== socket && !ownerSocket.destroyed) {
          socket.write(encodeFrame({ type: "error", message: "already owned" }));
          return;
        }
        ownerSocket = socket;
        socket.write(encodeFrame({ type: "owned" }));
        if (dropOwnerFile && fs.existsSync(dropOwnerFile)) {
          try { fs.unlinkSync(dropOwnerFile); } catch {}
          setTimeout(() => socket.destroy(), 20);
        }
      } else if (req.op === "prepare_handoff") {
        if (ownerSocket !== socket) {
          socket.write(encodeFrame({ type: "error", message: "not owner" }));
          return;
        }
        pendingTicket = crypto.randomBytes(12).toString("hex");
        socket.write(encodeFrame({
          type: "handoff",
          ticket: pendingTicket,
          expires_at: Date.now() + 120_000,
        }));
      } else if (req.op === "create_pty") {
        const id = nextPtyId++;
        const child = spawn(req.program, req.args || [], {
          cwd: req.cwd,
          env: req.env,
          stdio: ["pipe", "pipe", "pipe"],
        });
        const entry = {
          id,
          child,
          command: [req.program, ...(req.args || [])],
          cwd: req.cwd,
          groupId: req.group_id,
          title: req.title || "terminal",
          cols: req.cols || 120,
          rows: req.rows || 30,
          startedAt: Date.now(),
          lifecycle: { status: "running" },
          output: Buffer.alloc(0),
          subscribers: new Set(),
        };
        const onChunk = (buf) => {
          const start = entry.output.length;
          entry.output = Buffer.concat([entry.output, buf]);
          const end = entry.output.length;
          const wire = encodeBinaryOutput(start, end, buf);
          for (const sub of [...entry.subscribers]) {
            if (!sub.destroyed) sub.write(wire);
          }
        };
        child.stdout.on("data", onChunk);
        child.stderr.on("data", onChunk);
        child.on("exit", (code, signal) => {
          entry.lifecycle = { status: "exited", exit_code: code, signal };
          const wire = encodeFrame({
            type: "exited",
            exit_code: code,
            signal,
            final_offset: entry.output.length,
          });
          for (const sub of [...entry.subscribers]) {
            if (!sub.destroyed) sub.write(wire);
          }
        });
        ptys.set(id, entry);
        socket.write(encodeFrame({ type: "created", process: infoOf(entry) }));
      } else if (req.op === "list") {
        socket.write(encodeFrame({
          type: "processes",
          processes: [...ptys.values()].map(infoOf),
        }));
      } else if (req.op === "get") {
        const entry = ptys.get(req.id);
        if (!entry) {
          socket.write(encodeFrame({ type: "error", message: "not found" }));
          return;
        }
        socket.write(encodeFrame({ type: "process", process: infoOf(entry) }));
      } else if (req.op === "snapshot") {
        const entry = ptys.get(req.id);
        if (!entry) {
          socket.write(encodeFrame({ type: "error", message: "not found" }));
          return;
        }
        socket.write(encodeFrame({
          type: "snapshot",
          process: infoOf(entry),
          text: entry.output.toString("utf8"),
          checkpoint_base64: entry.output.toString("base64"),
          cursor_x: 0,
          cursor_y: 0,
        }));
      } else if (req.op === "subscribe") {
        const entry = ptys.get(req.id);
        if (!entry) {
          socket.write(encodeFrame({ type: "error", message: "not found" }));
          return;
        }
        const requested = Number(req.offset || 0);
        const replay = entry.output.subarray(requested);
        entry.subscribers.add(socket);
        socket.on("close", () => entry.subscribers.delete(socket));
        socket.write(encodeFrame({
          type: "attached",
          process: infoOf(entry),
          role: req.role || "controller",
          generation: 1,
          requested_offset: requested,
          available_offset: 0,
          end_offset: entry.output.length,
          truncated: false,
          replay_base64: replay.toString("base64"),
        }));
      } else if (req.op === "input") {
        const entry = ptys.get(req.id);
        if (entry && !entry.child.stdin.destroyed) {
          entry.child.stdin.write(Buffer.from(req.data_base64 || "", "base64"));
        }
        socket.write(encodeFrame({ type: "ok" }));
      } else if (req.op === "resize") {
        const entry = ptys.get(req.id);
        if (entry) {
          entry.cols = req.cols;
          entry.rows = req.rows;
        }
        socket.write(encodeFrame({ type: "ok" }));
      } else if (req.op === "terminate") {
        const entry = ptys.get(req.id);
        if (entry) {
          try { entry.child.kill("SIGTERM"); } catch {}
        }
        socket.write(encodeFrame({ type: "ok" }));
      } else if (req.op === "shutdown") {
        if (ignoreShutdown) return;
        socket.write(encodeFrame({ type: "ok" }));
        setImmediate(stopAllAndExit);
      } else {
        socket.write(encodeFrame({ type: "error", message: "unknown op" }));
      }
    }
  });
});

server.listen(socketPath, () => {
  fs.chmodSync(socketPath, 0o600);
  fs.writeFileSync(
    servicePath,
    JSON.stringify({
      instance_id: instanceId,
      pid: process.pid,
      protocol: 9,
      socket: socketPath,
      token,
      features: ["handoff"],
    }),
    { encoding: "utf8", mode: 0o600 },
  );
  fs.chmodSync(servicePath, 0o600);
});
`;

async function createFakeDaemonLauncher(rootDir: string, extraEnv: Record<string, string> = {}) {
  const scriptPath = path.join(rootDir, "fake-opencode-pty-daemon.cjs");
  await fs.writeFile(scriptPath, FAKE_PROTOCOL_DAEMON_SOURCE, { mode: 0o700 });
  return {
    binaryPath: process.execPath,
    skipBinaryChecksum: true,
    spawnDaemonProcess: (
      executable: string,
      args: readonly string[],
      options: { detached: boolean; windowsHide: boolean; stdio: "ignore" },
    ) =>
      spawn(executable, [scriptPath, ...args], {
        ...options,
        env: { ...process.env, ...extraEnv },
      }),
  };
}

test("protocol-faithful daemon keeps a live HTTP server alive across restart handoff and streams replay + live frames (runs in CI without vendored binary)", async () => {
  const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-proto-e2e-"));
  const runtimeRoot = path.join(tempRoot, "pty");
  const launcher = await createFakeDaemonLauncher(tempRoot);
  const daemon1 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });
  const daemon2 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });

  try {
    assert.deepEqual(await daemon1.listPtys("ws-ci"), []);

    const serverScript = [
      "const http = require('http');",
      "const srv = http.createServer((req, res) => { res.end('CI_ALIVE:' + process.pid); });",
      "srv.listen(0, '127.0.0.1', () => { console.log('DEV_READY:' + srv.address().port + ':' + process.pid); });",
      "process.stdin.on('data', (d) => { process.stdout.write('ECHO:' + d.toString('utf8')); });",
    ].join(" ");

    const created = await daemon1.createPty({
      program: process.execPath,
      args: ["-e", serverScript],
      cwd: tempRoot,
      env: { ...process.env, TERM: "xterm-256color" } as Record<string, string>,
      groupId: "ws-ci",
      title: "ci-dev-server",
      cols: 120,
      rows: 30,
    });
    assert.ok(daemon1.getInstanceId());
    const ready = await waitFor(async () => {
      const snap = await daemon1.snapshot(created.id);
      const match = /DEV_READY:(\d+):(\d+)/u.exec(snap.text);
      if (!match) return undefined;
      return { port: Number(match[1]), pid: Number(match[2]) };
    });
    assert.equal(await httpGet(`http://127.0.0.1:${ready.port}`), `CI_ALIVE:${ready.pid}`);

    // Prepare handoff and adopt from successor daemon2.
    const descriptor = await daemon1.prepareHandoff();
    assert.ok(descriptor);
    assert.equal(descriptor.instanceId, daemon1.getInstanceId());
    assert.equal(await daemon2.adoptHandoffIfPresent(), true);
    assert.equal(daemon2.getInstanceId(), descriptor.instanceId);
    await assert.rejects(() => fs.access(daemon1.getHandoffPath()));

    // HTTP server still alive after handoff.
    assert.equal(await httpGet(`http://127.0.0.1:${ready.port}`), `CI_ALIVE:${ready.pid}`);

    // Subscribe from cursor 0 receives non-empty replay AND live binary output frame after input.
    const liveChunks: string[] = [];
    const attachment = await daemon2.subscribe(created.id, {
      cursor: 0,
      attachmentId: "att-ci-1",
      role: "controller",
      takeover: true,
      onEvent: (event) => {
        if (event.type === "output") liveChunks.push(event.data.toString("utf8"));
      },
      onEnd: () => undefined,
    });
    assert.match(attachment.replay.data.toString("utf8"), /DEV_READY:/u);
    attachment.activate();
    await daemon2.input(created.id, "att-ci-1", 120, 30, Buffer.from("ping-live", "utf8"));
    await waitFor(async () => (liveChunks.join("").includes("ECHO:ping-live") ? true : undefined));
    attachment.detach();

    // Full shutdown terminates child, stops daemon, and removes runtime directory.
    await daemon2.shutdown();
    await waitFor(async () => {
      try {
        await httpGet(`http://127.0.0.1:${ready.port}`);
        return undefined;
      } catch {
        return true;
      }
    });
    assert.deepEqual(await fs.readdir(runtimeRoot), []);
  } finally {
    await daemon2.shutdown().catch(() => undefined);
    await fs.rm(tempRoot, { recursive: true, force: true });
  }
});

test("transient handoff adoption failure preserves descriptor and daemon so retry succeeds, while expired handoff and stale dirs are reaped", async () => {
  const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-retry-reap-"));
  const runtimeRoot = path.join(tempRoot, "pty");
  const failPingOnceFile = path.join(tempRoot, "fail-ping-once");
  const launcher = await createFakeDaemonLauncher(tempRoot, {
    FAKE_DAEMON_FAIL_PING_ONCE_FILE: failPingOnceFile,
  });
  const daemon1 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });
  // Zero retry delays + single attempt so the first call observes the transient failure.
  const daemon2 = new OpencodePtyDaemon({
    runtimeRoot,
    ...launcher,
    adoptionRetryDelaysMs: [],
  });

  try {
    const created = await daemon1.createPty({
      program: process.execPath,
      args: ["-e", "setInterval(() => {}, 1000);"],
      cwd: tempRoot,
      env: process.env as Record<string, string>,
      groupId: "ws-retry",
      title: "retry-test",
      cols: 80,
      rows: 24,
    });
    const descriptor = await daemon1.prepareHandoff();
    assert.ok(descriptor);

    // Arm a one-shot transient ping drop: first adoptHandoffIfPresent() fails transiently.
    await fs.writeFile(failPingOnceFile, "1");
    assert.equal(await daemon2.adoptHandoffIfPresent(), false);
    // Handoff descriptor MUST still exist (not deleted on transient failure),
    // and the handed-off daemon MUST still be alive for retry!
    await fs.access(daemon1.getHandoffPath());

    // Subsequent call retries (not memoized false) and adopts the live daemon!
    assert.equal(await daemon2.adoptHandoffIfPresent(), true);
    const list = await daemon2.listPtys("ws-retry");
    assert.equal(list.length, 1);
    assert.equal(list[0]?.id, created.id);
    await daemon2.shutdown();

    // Now test expired handoff reaping + orphaned stale runtime dir cleanup:
    const daemon3 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });
    await daemon3.createPty({
      program: process.execPath,
      args: ["-e", "setInterval(() => {}, 1000);"],
      cwd: tempRoot,
      env: process.env as Record<string, string>,
      groupId: "ws-orphan",
      title: "orphan-test",
      cols: 80,
      rows: 24,
    });
    const orphanDesc = await daemon3.prepareHandoff();
    assert.ok(orphanDesc);
    const orphanService = JSON.parse(
      await fs.readFile(path.join(orphanDesc.directory, "service.json"), "utf8"),
    ) as { pid: number };
    // Rewrite handoff.json as already expired.
    await fs.writeFile(
      daemon3.getHandoffPath(),
      JSON.stringify({ ...orphanDesc, expiresAt: Date.now() - 5_000 }),
      { mode: 0o600 },
    );

    const daemon4 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });
    assert.equal(await daemon4.adoptHandoffIfPresent(), false);
    // Expired handoff daemon was reaped and its runtime directory removed!
    await waitFor(async () => {
      try {
        process.kill(orphanService.pid, 0);
        return undefined;
      } catch {
        return true;
      }
    });
    assert.deepEqual(await fs.readdir(runtimeRoot), []);
  } finally {
    await daemon2.shutdown().catch(() => undefined);
    await fs.rm(tempRoot, { recursive: true, force: true });
  }
});

test("shutdown stops daemon even after owner socket drops and escalates to SIGKILL when daemon ignores shutdown", async () => {
  const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-reap-kill-"));
  const runtimeRoot = path.join(tempRoot, "pty");
  const dropOwnerFile = path.join(tempRoot, "drop-owner");
  await fs.writeFile(dropOwnerFile, "1");
  const launcher = await createFakeDaemonLauncher(tempRoot, {
    FAKE_DAEMON_IGNORE_SHUTDOWN: "1",
    FAKE_DAEMON_DROP_OWNER_FILE: dropOwnerFile,
  });
  const daemon = new OpencodePtyDaemon({
    runtimeRoot,
    ...launcher,
    shutdownTimeoutMs: 200,
    reapKillGraceMs: 100,
  });

  try {
    await daemon.createPty({
      program: process.execPath,
      args: ["-e", "setInterval(() => {}, 1000);"],
      cwd: tempRoot,
      env: process.env as Record<string, string>,
      groupId: "ws-drop",
      title: "drop-test",
      cols: 80,
      rows: 24,
    });
    const dirs = (await fs.readdir(runtimeRoot)).filter((name) => name !== "handoff.json");
    assert.equal(dirs.length, 1);
    const service = JSON.parse(
      await fs.readFile(path.join(runtimeRoot, dirs[0]!, "service.json"), "utf8"),
    ) as { pid: number; socket: string };

    // Wait for fake daemon to drop the owner socket (clearing daemon.owner/registration).
    await waitFor(async () => (daemon.getInstanceId() === null ? true : undefined));

    // Even with owner socket dropped AND daemon ignoring op:shutdown & SIGTERM,
    // shutdown() still finds the lastKnownDaemon, escalates to SIGKILL, and cleans runtime dir.
    await daemon.shutdown();
    await waitFor(async () => {
      try {
        process.kill(service.pid, 0);
        return undefined;
      } catch {
        return true;
      }
    });
    assert.deepEqual(await fs.readdir(runtimeRoot), []);
    await fs.unlink(service.socket).catch(() => undefined);
  } finally {
    await daemon.shutdown().catch(() => undefined);
    await fs.rm(tempRoot, { recursive: true, force: true });
  }
});

test("startup adoption reaps orphaned daemon and stale runtime directory left behind after SIGKILL without handoff.json", async () => {
  const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-sigkill-orphan-"));
  const runtimeRoot = path.join(tempRoot, "pty");
  const launcher = await createFakeDaemonLauncher(tempRoot);
  const daemon1 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });

  try {
    await daemon1.createPty({
      program: process.execPath,
      args: ["-e", "setInterval(() => {}, 1000);"],
      cwd: tempRoot,
      env: process.env as Record<string, string>,
      groupId: "ws-crash",
      title: "crash-test",
      cols: 80,
      rows: 24,
    });
    const dirs = (await fs.readdir(runtimeRoot)).filter((name) => name !== "handoff.json");
    assert.equal(dirs.length, 1);
    const service = JSON.parse(
      await fs.readFile(path.join(runtimeRoot, dirs[0]!, "service.json"), "utf8"),
    ) as { pid: number; socket: string };

    // Simulate Aiden dying via SIGKILL / shutdown ceiling (no handoff.json, no shutdown() call).
    const daemon2 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });
    assert.equal(await daemon2.adoptHandoffIfPresent(), false);

    await waitFor(async () => {
      try {
        process.kill(service.pid, 0);
        return undefined;
      } catch {
        return true;
      }
    });
    assert.deepEqual(await fs.readdir(runtimeRoot), []);
    await fs.unlink(service.socket).catch(() => undefined);
  } finally {
    await daemon1.shutdown().catch(() => undefined);
    await fs.rm(tempRoot, { recursive: true, force: true });
  }
});

test("discover refuses insecurely permissioned service.json before trusting or connecting", async () => {
  const tempRoot = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-perms-"));
  const runtimeRoot = path.join(tempRoot, "pty");
  const launcher = await createFakeDaemonLauncher(tempRoot);
  const daemon1 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });
  const daemon2 = new OpencodePtyDaemon({ runtimeRoot, ...launcher });

  try {
    await daemon1.createPty({
      program: process.execPath,
      args: ["-e", "setInterval(() => {}, 1000);"],
      cwd: tempRoot,
      env: process.env as Record<string, string>,
      groupId: "ws-perm",
      title: "perm-test",
      cols: 80,
      rows: 24,
    });
    const descriptor = await daemon1.prepareHandoff();
    assert.ok(descriptor);

    // Tamper service.json permissions to world-readable 0644 -> adoption must refuse it.
    await fs.chmod(path.join(descriptor.directory, "service.json"), 0o644);
    assert.equal(await daemon2.adoptHandoffIfPresent(), false);
    await assert.rejects(() => fs.access(daemon1.getHandoffPath()));
  } finally {
    await daemon1.shutdown().catch(() => undefined);
    await fs.rm(tempRoot, { recursive: true, force: true });
  }
});

test(
  "opencode-pty daemon keeps a live HTTP dev server alive across restart handoff and stops cleanly on full shutdown",
  { skip: !(await hasVendoredBinary()) },
  async () => {
    const runtimeRoot = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pty-e2e-"));
    const daemon1 = new OpencodePtyDaemon({
      runtimeRoot,
      binaryPath: VENDORED_BINARY,
    });
    const daemon2 = new OpencodePtyDaemon({
      runtimeRoot,
      binaryPath: VENDORED_BINARY,
    });

    try {
      // List before any terminal exists never spawns a daemon.
      assert.deepEqual(await daemon1.listPtys("ws-dev"), []);

      // Start an HTTP server inside a daemon PTY.
      const serverScript = [
        "const http = require('http');",
        "const srv = http.createServer((req, res) => { res.end('ALIVE:' + process.pid); });",
        "srv.listen(0, '127.0.0.1', () => { console.log('DEV_READY:' + srv.address().port + ':' + process.pid); });",
      ].join(" ");

      const created = await daemon1.createPty({
        program: process.execPath,
        args: ["-e", serverScript],
        cwd: runtimeRoot,
        env: { ...process.env, TERM: "xterm-256color" } as Record<string, string>,
        groupId: "ws-dev",
        title: "dev-server",
        cols: 120,
        rows: 30,
      });
      assert.equal(created.group_id, "ws-dev");
      assert.equal(created.lifecycle.status, "running");
      assert.ok(typeof created.pid === "number" && created.pid > 0);

      // Wait until the server prints DEV_READY:<port>:<pid>.
      const ready = await waitFor(async () => {
        const snap = await daemon1.snapshot(created.id);
        const match = /DEV_READY:(\d+):(\d+)/u.exec(snap.text);
        if (!match) return undefined;
        return {
          port: Number(match[1]),
          pid: Number(match[2]),
          checkpoint: snap.checkpoint,
        };
      });
      assert.equal(ready.pid, created.pid);
      assert.ok(ready.checkpoint.length > 0);
      assert.equal(await httpGet(`http://127.0.0.1:${ready.port}`), `ALIVE:${ready.pid}`);

      // Prepare restart handoff (simulating Update and restart).
      const descriptor = await daemon1.prepareHandoff();
      assert.ok(descriptor);
      assert.ok(descriptor.expiresAt > Date.now());
      assert.ok(descriptor.expiresAt <= Date.now() + OPENCODE_PTY_HANDOFF_TTL_MS + 1_000);

      // Verify private permissions on runtime dir (0700) and handoff file (0600).
      const dirStat = await fs.stat(runtimeRoot);
      assert.equal(dirStat.mode & 0o777, 0o700);
      const fileStat = await fs.stat(daemon1.getHandoffPath());
      assert.equal(fileStat.mode & 0o777, 0o600);

      // Successor Aiden instance adopts the daemon with the ticket.
      assert.equal(await daemon2.adoptHandoffIfPresent(), true);
      // Handoff descriptor is deleted immediately upon adoption.
      await assert.rejects(() => fs.access(daemon1.getHandoffPath()));

      // Surviving terminal is listed under the workspace group with the same PID.
      const surviving = await daemon2.listPtys("ws-dev");
      assert.equal(surviving.length, 1);
      assert.equal(surviving[0]?.id, created.id);
      assert.equal(surviving[0]?.pid, created.pid);

      // HTTP server is still alive and serving requests after handoff!
      assert.equal(await httpGet(`http://127.0.0.1:${ready.port}`), `ALIVE:${ready.pid}`);

      // Subscribe replay-to-live restores VT checkpoint and receives live events.
      const snapAfter = await daemon2.snapshot(created.id);
      assert.match(snapAfter.text, /DEV_READY:/u);

      const attachment = await daemon2.subscribe(created.id, {
        cursor: snapAfter.process.output_tail,
        attachmentId: "att-successor",
        role: "controller",
        takeover: true,
        onEvent: () => undefined,
        onEnd: () => undefined,
      });
      attachment.activate();
      attachment.detach();

      // Full quit shutdown terminates the PTY and stops the daemon cleanly.
      await daemon2.shutdown();
      await waitFor(async () => {
        try {
          await httpGet(`http://127.0.0.1:${ready.port}`);
          return undefined;
        } catch {
          return true;
        }
      });
    } finally {
      await daemon2.shutdown().catch(() => undefined);
      await fs.rm(runtimeRoot, { recursive: true, force: true });
    }
  },
);
