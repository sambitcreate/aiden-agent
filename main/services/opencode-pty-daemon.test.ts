import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  OPENCODE_PTY_HANDOFF_TTL_MS,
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
  } finally {
    await fs.rm(root, { recursive: true, force: true });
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
