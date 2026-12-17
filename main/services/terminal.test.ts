import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import { mkdtemp, open, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import type { IPty, spawn } from "node-pty";
import {
  resolveNodePtyDiskPackageDir,
  resolveNodePtySpawnHelperPaths,
} from "./terminal-spawn-helper.js";
import {
  TerminalInputOrder,
  TerminalService,
  foregroundCommandName,
  mergeRestoredScrollback,
  parseDaemonSessionId,
  parseForegroundState,
  parseProcStatCpuMs,
  readForegroundState,
  type ForegroundState,
  type TerminalHistoryStoreLike,
} from "./terminal.js";
import type { RendererDocumentOwner } from "./renderer-document-owner.js";
import {
  OpencodePtyDaemonError,
  type DaemonAttachment,
  type DaemonHandoffDescriptor,
  type DaemonProcessInfo,
  type DaemonSnapshotResult,
  type DaemonStreamEvent,
  type DaemonSubscribeInput,
  type OpencodePtyDaemonClient,
} from "./opencode-pty-daemon.js";
import { deferred } from "../shared/async-test-support.js";

function ownerState(documentId = "document-1", id = 42) {
  let destroyed = false;
  const listeners = new Set<() => void>();
  const sent: Array<{ channel: string; payload: unknown }> = [];
  const owner: RendererDocumentOwner = {
    id,
    documentId,
    isDestroyed: () => destroyed,
    send: (channel, payload) => {
      sent.push({ channel, payload });
    },
    onInvalidated: (listener) => {
      listeners.add(listener);
      if (destroyed) listener();
      return () => listeners.delete(listener);
    },
  };
  return {
    owner,
    sent,
    destroy: () => {
      destroyed = true;
      for (const listener of [...listeners]) listener();
    },
  };
}

function fakePty(pid = 999_999) {
  let killed = false;
  let dataListener: ((data: string) => void) | undefined;
  let exitListener: ((event: { exitCode: number; signal?: number }) => void) | undefined;
  const writes: string[] = [];
  const resizes: Array<{ cols: number; rows: number }> = [];
  const pty = {
    pid,
    kill: () => {
      killed = true;
    },
    onData: (listener: (data: string) => void) => {
      dataListener = listener;
      return { dispose: () => undefined };
    },
    onExit: (listener: (event: { exitCode: number; signal?: number }) => void) => {
      exitListener = listener;
      return { dispose: () => undefined };
    },
    resize: (cols: number, rows: number) => {
      resizes.push({ cols, rows });
    },
    write: (data: string) => {
      writes.push(data);
    },
  } as unknown as IPty;
  return {
    pty,
    killed: () => killed,
    writes,
    resizes,
    emitData: (data: string) => dataListener?.(data),
    emitExit: (exitCode = 0, signal?: number) => exitListener?.({ exitCode, signal }),
  };
}

test("invalid PTY identities never signal a process group or bypass the removal hold", async () => {
  for (const pid of [0, -1, Number.NaN, Number.POSITIVE_INFINITY]) {
    const owner = ownerState();
    const child = fakePty(pid);
    const signaled: number[] = [];
    const service = new TerminalService({
      prepareSpawnHelper: async () => undefined,
      spawnPty: (() => child.pty) as typeof spawn,
      signalProcess: (target) => {
        signaled.push(target);
      },
    });
    await assert.rejects(
      service.create("managed-workspace", "/tmp", owner.owner),
      /terminal process identity could not be verified/u,
    );
    assert.deepEqual(signaled, []);
    assert.equal(child.killed(), false, "node-pty kill also signals its reported PID");
    for (let attempt = 0; attempt < 2; attempt += 1) {
      await assert.rejects(
        service.closeForWorkspaceAndWait("managed-workspace", 10),
        /cannot safely remove it in this session/u,
      );
    }
  }
});

test("renderer destruction during terminal revalidation prevents spawn", async () => {
  const owner = ownerState();
  const revalidation = deferred();
  let spawnCount = 0;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => {
      spawnCount += 1;
      return fakePty().pty;
    }) as typeof spawn,
  });

  const creating = service.create(
    "workspace-1",
    "/tmp",
    owner.owner,
    undefined,
    () => revalidation.promise,
  );
  await new Promise<void>((resolve) => setImmediate(resolve));
  owner.destroy();
  revalidation.resolve();

  await assert.rejects(creating, /workspace changed before the terminal could start/u);
  assert.equal(spawnCount, 0);
});

test("renderer destruction at the synchronous spawn boundary kills the new PTY", async () => {
  const owner = ownerState();
  const child = fakePty();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => {
      owner.destroy();
      return child.pty;
    }) as typeof spawn,
  });

  await assert.rejects(
    service.create("workspace-1", "/tmp", owner.owner),
    /workspace changed before the terminal could start/u,
  );
  assert.equal(child.killed(), true);
  assert.throws(() => service.workspaceId("missing", owner.owner), /unavailable/u);
  child.emitExit(0);
  await service.closeForWorkspaceAndWait("workspace-1", 10);
});

test("synchronous owner invalidation during terminal subscription still permits a later drain", async () => {
  const stableOwner = ownerState();
  const child = fakePty();
  const owner: RendererDocumentOwner = {
    ...stableOwner.owner,
    onInvalidated: (listener) => {
      listener();
      return () => undefined;
    },
  };
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
  });

  await assert.rejects(
    service.create("workspace-1", "/tmp", owner),
    /renderer document changed before the terminal could start/u,
  );
  assert.equal(child.killed(), true);
  await assert.rejects(
    service.closeForWorkspaceAndWait("workspace-1", 10),
    /terminal process is still exiting/u,
  );
  child.emitExit(0);
  await service.closeForWorkspaceAndWait("workspace-1", 10);
});

test("renderer reload invalidates a pending terminal before helper preparation can spawn", async () => {
  const owner = ownerState();
  const helper = deferred();
  let spawnCount = 0;
  const service = new TerminalService({
    prepareSpawnHelper: () => helper.promise,
    spawnPty: (() => {
      spawnCount += 1;
      return fakePty().pty;
    }) as typeof spawn,
  });

  const creating = service.create("workspace-1", "/tmp", owner.owner);
  await new Promise<void>((resolve) => setImmediate(resolve));
  service.closeForWebContents(owner.owner.id);
  helper.resolve();

  await assert.rejects(creating, /workspace changed before the terminal could start/u);
  assert.equal(spawnCount, 0);
});

test("a replacement renderer document cannot inherit an existing terminal", async () => {
  const original = ownerState("document-1");
  const replacement = ownerState("document-2");
  const child = fakePty();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
  });
  const session = await service.create("workspace-1", "/tmp", original.owner);

  assert.equal(service.workspaceId(session.id, original.owner), "workspace-1");
  assert.throws(() => service.workspaceId(session.id, replacement.owner), /unavailable/u);
  original.destroy();
  assert.equal(child.killed(), true);
  assert.throws(() => service.workspaceId(session.id, original.owner), /unavailable/u);
});

test("a throwing PTY kill cannot escape renderer-document teardown", async () => {
  const original = ownerState("document-1");
  let killAttempted = false;
  const child = fakePty();
  child.pty.kill = () => {
    killAttempted = true;
    throw new Error("simulated PTY kill failure");
  };
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
  });
  const session = await service.create("workspace-1", "/tmp", original.owner);

  assert.doesNotThrow(original.destroy);
  assert.equal(killAttempted, true);
  assert.throws(() => service.workspaceId(session.id, original.owner), /unavailable/u);
});

test("shell resolution falls back to the first executable candidate", async () => {
  const owner = ownerState();
  let spawnedShell = "";
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    // A missing first choice and a real executable second choice; the second
    // must win without surfacing the missing one as an error.
    shellCandidates: () => ["/definitely/not/a/shell", "/bin/sh"],
    spawnPty: ((file: string) => {
      spawnedShell = file;
      return fakePty().pty;
    }) as typeof spawn,
  });

  await service.create("workspace-1", "/tmp", owner.owner);
  assert.equal(spawnedShell, "/bin/sh");
});

test("terminal inherits the macOS user CLI directories from a GUI launch", async () => {
  if (process.platform !== "darwin") return;
  const owner = ownerState();
  let childPath = "";
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    spawnPty: ((_file: string, _args: string[], options: { env: Record<string, string> }) => {
      childPath = options.env.PATH;
      return fakePty().pty;
    }) as typeof spawn,
  });
  await service.create("workspace-1", "/tmp", owner.owner);
  assert.ok(childPath.split(":").includes(path.join(process.env.HOME!, ".local", "bin")));
  assert.ok(childPath.split(":").includes("/opt/homebrew/bin"));
});

test("shell resolution rejects descriptively when no candidate is executable", async () => {
  const owner = ownerState();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/definitely/not/a/shell", "/also/not/real"],
    spawnPty: (() => fakePty().pty) as typeof spawn,
  });

  await assert.rejects(
    service.create("workspace-1", "/tmp", owner.owner),
    /No executable shell found/u,
  );
});

test("a non-executable spawn-helper is chmod'd and verified before spawn", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-helper-"));
  const helper = path.join(dir, "spawn-helper");
  // Create the helper without its execute bit, exactly as npm's prebuilt
  // archive restores it. open() defaults to 0o666 masked by umask.
  const handle = await open(helper, "w", 0o644);
  await handle.close();

  const owner = ownerState();
  const service = new TerminalService({
    spawnHelperPaths: async () => [helper],
    spawnPty: (() => fakePty().pty) as typeof spawn,
  });

  await service.create("workspace-1", "/tmp", owner.owner);
  const { mode } = await stat(helper);
  assert.notEqual(mode & 0o111, 0, "spawn-helper should have been made executable");

  await rm(dir, { recursive: true, force: true });
});

test("a missing prebuilds directory is a no-op (node-pty picks its own path)", async () => {
  const owner = ownerState();
  // A non-existent helper path: the guard must not throw, because some layouts
  // legitimately have no separate helper. node-pty then surfaces any real
  // failure with its own error.
  const service = new TerminalService({
    spawnHelperPaths: async () => [path.join(tmpdir(), "definitely-missing-pty-helper")],
    spawnPty: (() => fakePty().pty) as typeof spawn,
  });

  const session = await service.create("workspace-1", "/tmp", owner.owner);
  // Reaching here without throwing is the assertion: a missing helper path must
  // not break terminal creation, since the guard treats it as "not present".
  assert.equal(typeof session.id, "string");
});

test("packaged spawn-helper checks target the unpacked filesystem path", () => {
  const packaged = path.join(
    "/Applications",
    "Aiden Agent.app",
    "Contents",
    "Resources",
    "app.asar",
    "node_modules",
    "node-pty",
  );
  const unpacked = resolveNodePtyDiskPackageDir(packaged);

  assert.equal(
    unpacked,
    path.join(
      "/Applications",
      "Aiden Agent.app",
      "Contents",
      "Resources",
      "app.asar.unpacked",
      "node_modules",
      "node-pty",
    ),
  );
  assert.equal(resolveNodePtyDiskPackageDir(unpacked), unpacked, "rewrite must be idempotent");
});

test("production spawn-helper discovery reads only the unpacked ASAR directory", async () => {
  const packaged = path.join(
    "/Applications",
    "Aiden Agent.app",
    "Contents",
    "Resources",
    "app.asar",
    "node_modules",
    "node-pty",
  );
  const reads: string[] = [];
  const helpers = await resolveNodePtySpawnHelperPaths(packaged, async (directory) => {
    reads.push(directory);
    return ["darwin-arm64", "darwin-x64"];
  });
  const unpackedPrebuilds = path.join(
    "/Applications",
    "Aiden Agent.app",
    "Contents",
    "Resources",
    "app.asar.unpacked",
    "node_modules",
    "node-pty",
    "prebuilds",
  );

  assert.deepEqual(reads, [unpackedPrebuilds]);
  assert.deepEqual(helpers, [
    path.join(
      "/Applications",
      "Aiden Agent.app",
      "Contents",
      "Resources",
      "app.asar.unpacked",
      "node_modules",
      "node-pty",
      "build",
      "Release",
      "spawn-helper",
    ),
    path.join(unpackedPrebuilds, "darwin-arm64", "spawn-helper"),
    path.join(unpackedPrebuilds, "darwin-x64", "spawn-helper"),
  ]);
  assert.equal(
    helpers.some((helper) => /app\.asar[/\\]/u.test(helper)),
    false,
  );
});

test("spawn-helper discovery handles node_modules.asar and absent prebuilds", async () => {
  const packaged = path.join(
    "/Applications",
    "Aiden Agent.app",
    "Contents",
    "Resources",
    "node_modules.asar",
    "node-pty",
  );
  const reads: string[] = [];
  const helpers = await resolveNodePtySpawnHelperPaths(packaged, async (directory) => {
    reads.push(directory);
    throw new Error("missing");
  });

  assert.deepEqual(helpers, [
    path.join(
      "/Applications",
      "Aiden Agent.app",
      "Contents",
      "Resources",
      "node_modules.asar.unpacked",
      "node-pty",
      "build",
      "Release",
      "spawn-helper",
    ),
  ]);
  assert.deepEqual(reads, [
    path.join(
      "/Applications",
      "Aiden Agent.app",
      "Contents",
      "Resources",
      "node_modules.asar.unpacked",
      "node-pty",
      "prebuilds",
    ),
  ]);
});

test("a spawn-helper that is already executable is left untouched", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-helper-ok-"));
  const helper = path.join(dir, "spawn-helper");
  const handle = await open(helper, "w", 0o755);
  await handle.close();
  const before = (await stat(helper)).mode;

  const owner = ownerState();
  const service = new TerminalService({
    spawnHelperPaths: async () => [helper],
    spawnPty: (() => fakePty().pty) as typeof spawn,
  });

  await service.create("workspace-1", "/tmp", owner.owner);
  const after = (await stat(helper)).mode;
  // An already-executable helper must not be needlessly rewritten (avoids
  // touching read-only packaged copies on every terminal open).
  assert.equal(after, before);

  await rm(dir, { recursive: true, force: true });
});

test("shell retry loop falls back when the preferred shell fails to spawn", async () => {
  const owner = ownerState();
  let spawnedShell = "";
  // The first candidate throws the exact retryable error; the second wins.
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    // Both candidates must be "executable" so they enter the spawn loop; the
    // spawn itself is what throws here.
    shellCandidates: () => ["/bin/zsh", "/bin/sh"],
    shellIsExecutable: () => true,
    spawnPty: ((file: string) => {
      if (file === "/bin/zsh") throw new Error("posix_spawnp failed.");
      spawnedShell = file;
      return fakePty().pty;
    }) as typeof spawn,
  });

  const session = await service.create("workspace-1", "/tmp", owner.owner);
  assert.equal(spawnedShell, "/bin/sh");
  assert.equal(session.resolvedShell, "/bin/sh");
  assert.equal(session.preferredShellSkipped, true);
});

test("a non-retryable spawn error surfaces immediately instead of falling back", async () => {
  const owner = ownerState();
  let attempts = 0;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/zsh", "/bin/sh"],
    shellIsExecutable: () => true,
    spawnPty: (() => {
      attempts += 1;
      // EINVAL is NOT a "missing shell" error — it must not be masked.
      const error = new Error("EINVAL");
      (error as Error & { code?: string }).code = "EINVAL";
      throw error;
    }) as typeof spawn,
  });

  await assert.rejects(service.create("workspace-1", "/tmp", owner.owner), /EINVAL/u);
  // Only the first candidate was tried; no fallback.
  assert.equal(attempts, 1);
});

test("all shells failing to spawn throws a descriptive error listing attempts", async () => {
  const owner = ownerState();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/zsh", "/bin/bash"],
    shellIsExecutable: () => true,
    spawnPty: (() => {
      throw new Error("posix_spawnp failed.");
    }) as typeof spawn,
  });

  await assert.rejects(
    service.create("workspace-1", "/tmp", owner.owner),
    /Could not launch any shell.*\/bin\/zsh.*\/bin\/bash/u,
  );
});

test("the first candidate succeeding reports preferredShellSkipped false", async () => {
  const owner = ownerState();
  let spawnedShell = "";
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/zsh", "/bin/sh"],
    shellIsExecutable: () => true,
    spawnPty: ((file: string) => {
      spawnedShell = file;
      return fakePty().pty;
    }) as typeof spawn,
  });

  const session = await service.create("workspace-1", "/tmp", owner.owner);
  assert.equal(spawnedShell, "/bin/zsh");
  assert.equal(session.resolvedShell, "/bin/zsh");
  assert.equal(session.preferredShellSkipped, false);
});

test("persisted history seeds a reopened terminal buffer", async () => {
  const owner = ownerState();
  let history = "prior output\n";
  let flushAllCount = 0;
  // A minimal in-memory history store stub.
  const historyStore = {
    read: async () => history,
    append: (_ws: string, data: string) => {
      history += data;
    },
    flush: async () => undefined,
    flushAll: async () => {
      flushAllCount += 1;
    },
  };
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => fakePty().pty) as typeof spawn,
  });
  service.installHistoryStore(historyStore);
  assert.throws(() => service.installHistoryStore(historyStore), /already initialized/u);

  const session = await service.create("workspace-1", "/tmp", owner.owner);
  // The restored history is available via snapshot, so the renderer can
  // re-hydrate the Ghostty surface with the prior session's output.
  const snapshot = service.snapshot(session.id, owner.owner);
  assert.equal(snapshot.buffer, "prior output\n");
  await service.flushHistory();
  assert.equal(flushAllCount, 1);
});

test("terminal history finishes before spawn and access is revalidated afterward", async () => {
  const owner = ownerState();
  const historyReady = deferred();
  const child = fakePty();
  const order: string[] = [];
  const appended: string[] = [];
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => {
      order.push("spawn");
      // Even the first queued callback must see an installed output listener.
      queueMicrotask(() => child.emitData("prompt> "));
      return child.pty;
    }) as typeof spawn,
    historyStore: {
      read: async () => {
        order.push("history-start");
        await historyReady.promise;
        order.push("history-end");
        return "prior output\n";
      },
      append: (_workspaceId, data) => appended.push(data),
      flush: async () => undefined,
    },
  });
  const creating = service.create("workspace-1", "/tmp", owner.owner, undefined, async () => {
    order.push("revalidate");
  });
  await new Promise<void>((resolve) => setImmediate(resolve));
  const orderDuringRead = [...order];
  historyReady.resolve();
  const session = await creating;

  assert.deepEqual(orderDuringRead, ["history-start"]);
  assert.deepEqual(order, ["history-start", "history-end", "revalidate", "spawn"]);
  assert.deepEqual(service.snapshot(session.id, owner.owner), {
    buffer: "prior output\nprompt> ",
    sequence: 2,
  });
  assert.deepEqual(appended, ["prompt> "]);
  service.close(session.id, owner.owner);
});

test("a history read failure cannot leak an unowned shell", async () => {
  const owner = ownerState();
  let spawnCount = 0;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => {
      spawnCount += 1;
      return fakePty().pty;
    }) as typeof spawn,
    historyStore: {
      read: async () => {
        throw new Error("history failed");
      },
      append: () => undefined,
      flush: async () => undefined,
    },
  });
  await assert.rejects(service.create("workspace-1", "/tmp", owner.owner), /history failed/u);
  assert.equal(spawnCount, 0);
});

test("terminal cancellation during history restore prevents shell startup", async (t) => {
  for (const cancellation of ["document", "web-contents", "admission"] as const) {
    await t.test(cancellation, async () => {
      const owner = ownerState();
      const historyReady = deferred();
      const admission = new AbortController();
      let spawnCount = 0;
      let revalidations = 0;
      const service = new TerminalService({
        prepareSpawnHelper: async () => undefined,
        spawnPty: (() => {
          spawnCount += 1;
          return fakePty().pty;
        }) as typeof spawn,
        historyStore: {
          read: async () => {
            await historyReady.promise;
            return "prior output";
          },
          append: () => undefined,
          flush: async () => undefined,
        },
      });
      const creating = service.create(
        "workspace-1",
        "/tmp",
        owner.owner,
        admission.signal,
        async () => {
          revalidations += 1;
        },
      );
      await new Promise<void>((resolve) => setImmediate(resolve));
      if (cancellation === "document") owner.destroy();
      else if (cancellation === "web-contents") service.closeForWebContents(owner.owner.id);
      else admission.abort();
      historyReady.resolve();

      await assert.rejects(creating, /workspace changed before the terminal could start/u);
      assert.equal(spawnCount, 0);
      assert.equal(revalidations, 0);
    });
  }
});

test("an immediately exiting shell is observed and releases its session", async () => {
  const owner = ownerState();
  const child = fakePty();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => {
      queueMicrotask(() => child.emitExit(7));
      return child.pty;
    }) as typeof spawn,
  });
  const session = await service.create("workspace-1", "/tmp", owner.owner);
  assert.deepEqual(owner.sent, [
    {
      channel: "terminal:exit",
      payload: { sessionId: session.id, exitCode: 7, signal: undefined },
    },
  ]);
  assert.throws(() => service.snapshot(session.id, owner.owner), /unavailable/u);
});

test("concurrent terminal opens enforce the session cap before spawning", async (t) => {
  for (const withHistory of [false, true]) {
    await t.test(withHistory ? "with history" : "without history", async () => {
      const owner = ownerState();
      const historyReady = deferred();
      let spawnCount = 0;
      const service = new TerminalService({
        prepareSpawnHelper: async () => undefined,
        spawnPty: (() => {
          spawnCount += 1;
          return fakePty().pty;
        }) as typeof spawn,
        historyStore: withHistory
          ? {
              read: async () => {
                await historyReady.promise;
                return "prior output";
              },
              append: () => undefined,
              flush: async () => undefined,
            }
          : undefined,
      });
      const opening = Promise.allSettled(
        Array.from({ length: 10 }, (_, index) =>
          service.create(`workspace-${index}`, "/tmp", owner.owner),
        ),
      );
      historyReady.resolve();
      const results = await opening;
      assert.equal(results.filter((result) => result.status === "fulfilled").length, 8);
      const rejected = results.filter((result) => result.status === "rejected");
      assert.equal(rejected.length, 2);
      for (const result of rejected) {
        assert.match(String(result.reason), /maximum of 8 terminal sessions/u);
      }
      assert.equal(spawnCount, 8);
      service.closeForWebContents(owner.owner.id);
      await service.create("workspace-replacement", "/tmp", owner.owner);
      assert.equal(spawnCount, 9);
      service.closeForWebContents(owner.owner.id);
    });
  }
});

test("terminal sessions cover input, resize, output, snapshot, history, and natural exit", async () => {
  const owner = ownerState();
  const child = fakePty();
  const appended: Array<{ workspaceId: string; data: string }> = [];
  const observed: Array<{ workspaceId: string; data: string }> = [];
  let flushCount = 0;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
    historyStore: {
      read: async () => "restored\n",
      append: (workspaceId, data) => appended.push({ workspaceId, data }),
      flush: async () => {
        flushCount += 1;
      },
    },
  });
  const session = await service.create("workspace-1", "/tmp", owner.owner);
  service.setOutputObserver((workspaceId, data) => {
    observed.push({ workspaceId, data });
    throw new Error("An optional browser suggestion failed.");
  });

  assert.deepEqual(service.snapshot(session.id, owner.owner), {
    buffer: "restored\n",
    sequence: 1,
  });
  service.write(session.id, "printf ready\\n", owner.owner);
  assert.deepEqual(child.writes, ["printf ready\\n"]);
  assert.throws(() => service.write(session.id, "", owner.owner), /non-empty message/u);
  assert.throws(
    () => service.write(session.id, "x".repeat(64_001), owner.owner),
    /smaller than 64 KB/u,
  );
  service.resize(session.id, 999, "invalid", owner.owner);
  assert.deepEqual(child.resizes, [{ cols: 500, rows: 30 }]);

  child.emitData("live output\n");
  assert.deepEqual(service.snapshot(session.id, owner.owner), {
    buffer: "restored\nlive output\n",
    sequence: 2,
  });
  assert.deepEqual(appended, [{ workspaceId: "workspace-1", data: "live output\n" }]);
  assert.deepEqual(observed, [{ workspaceId: "workspace-1", data: "live output\n" }]);
  assert.deepEqual(owner.sent[owner.sent.length - 1], {
    channel: "terminal:data",
    payload: { sessionId: session.id, sequence: 2, data: "live output\n" },
  });

  child.emitExit(7, 15);
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(flushCount, 1);
  assert.deepEqual(owner.sent[owner.sent.length - 1], {
    channel: "terminal:exit",
    payload: { sessionId: session.id, exitCode: 7, signal: 15 },
  });
  assert.throws(() => service.workspaceId(session.id, owner.owner), /unavailable/u);
});

test("terminal teardown is scoped by workspace and renderer web contents", async () => {
  const firstOwner = ownerState("document-1", 41);
  const secondOwner = ownerState("document-2", 42);
  const children = [fakePty(), fakePty(), fakePty()];
  let spawnIndex = 0;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => children[spawnIndex++]!.pty) as typeof spawn,
  });
  const first = await service.create("workspace-a", "/tmp", firstOwner.owner);
  const second = await service.create("workspace-b", "/tmp", firstOwner.owner);
  const third = await service.create("workspace-b", "/tmp", secondOwner.owner);

  assert.equal(service.hasOpenSession("workspace-a"), true);
  assert.equal(service.hasOpenSession("workspace-c"), false);

  service.closeForWorkspace("workspace-a");
  assert.equal(
    service.hasOpenSession("workspace-a"),
    false,
    "a closed shell no longer holds the worktree",
  );
  assert.equal(service.hasOpenSession("workspace-b"), true);
  assert.equal(children[0]!.killed(), true);
  assert.equal(children[1]!.killed(), false);
  assert.equal(children[2]!.killed(), false);
  assert.throws(() => service.snapshot(first.id, firstOwner.owner), /unavailable/u);
  assert.equal(service.workspaceId(second.id, firstOwner.owner), "workspace-b");
  assert.equal(service.workspaceId(third.id, secondOwner.owner), "workspace-b");

  service.closeForWebContents(firstOwner.owner.id);
  assert.equal(children[1]!.killed(), true);
  assert.equal(children[2]!.killed(), false);
  service.close(third.id, secondOwner.owner);
  assert.equal(children[2]!.killed(), true);
  assert.deepEqual(secondOwner.sent[secondOwner.sent.length - 1], {
    channel: "terminal:exit",
    payload: { sessionId: third.id, exitCode: null, signal: "SIGHUP" },
  });
});

test("shellPids lists each open session's shell pid and drops it when the session closes", async () => {
  const owner = ownerState("document-1", 41);
  const children = [fakePty(4_101), fakePty(4_102)];
  let spawnIndex = 0;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => children[spawnIndex++]!.pty) as typeof spawn,
  });
  assert.deepEqual(service.shellPids(), []);
  const first = await service.create("workspace-a", "/tmp", owner.owner);
  await service.create("workspace-b", "/tmp", owner.owner);
  assert.deepEqual([...service.shellPids()].sort(), [4_101, 4_102]);
  service.close(first.id, owner.owner);
  assert.deepEqual(service.shellPids(), [4_102]);
});

test("managed worktree removal waits for owned terminal exit and reports a stuck shell", async () => {
  const owner = ownerState();
  const child = fakePty();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
  });
  await service.create("managed-workspace", "/tmp", owner.owner);

  let settled = false;
  const closing = service.closeForWorkspaceAndWait("managed-workspace", 100).then(() => {
    settled = true;
  });
  assert.equal(child.killed(), true);
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(settled, false, "signalling the PTY is not proof that it exited");
  child.emitExit(0);
  await closing;
  assert.equal(settled, true);

  const stuck = fakePty();
  const stuckService = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => stuck.pty) as typeof spawn,
  });
  await stuckService.create("managed-workspace", "/tmp", owner.owner);
  await assert.rejects(
    stuckService.closeForWorkspaceAndWait("managed-workspace", 10),
    /terminal process is still exiting/u,
  );
  await assert.rejects(
    stuckService.closeForWorkspaceAndWait("managed-workspace", 10),
    /terminal process is still exiting/u,
  );
  stuck.emitExit(0);
  await stuckService.closeForWorkspaceAndWait("managed-workspace", 10);
});

test("managed worktree removal refuses a surviving job in the PTY session after shell exit", async () => {
  const owner = ownerState();
  const child = fakePty();
  let sessionHasSurvivor = true;
  let inventoryAvailable = false;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
    // The job has a different PID and process group but retains the shell's
    // POSIX session ID after the shell and controlling PTY disappear.
    sessionHasMembers: async (sessionId) => {
      assert.equal(sessionId, child.pty.pid);
      if (!inventoryAvailable) throw new Error("process inventory unavailable");
      return sessionHasSurvivor;
    },
  });
  await service.create("managed-workspace", "/tmp", owner.owner);
  child.emitExit(0);

  await assert.rejects(
    service.closeForWorkspaceAndWait("managed-workspace", 10),
    /could not verify terminal jobs/u,
  );
  inventoryAvailable = true;
  await assert.rejects(
    service.closeForWorkspaceAndWait("managed-workspace", 10),
    /terminal job is still running/u,
  );
  sessionHasSurvivor = false;
  await service.closeForWorkspaceAndWait("managed-workspace", 10);
});

test(
  "a shell that ignores hangup is killed so worktree removal can finish",
  { skip: process.platform === "win32" },
  async () => {
    const owner = ownerState();
    const child = fakePty();
    const signals: Array<[number, NodeJS.Signals]> = [];
    const service = new TerminalService({
      prepareSpawnHelper: async () => undefined,
      spawnPty: (() => child.pty) as typeof spawn,
      killGraceMs: 20,
      sessionHasMembers: async () => false,
      // The shell traps SIGHUP and dies only to SIGKILL.
      signalProcess: (target, signal) => {
        signals.push([target, signal]);
        if (signal === "SIGKILL") child.emitExit(0, 9);
      },
    });
    await service.create("managed-workspace", "/tmp", owner.owner);

    await service.closeForWorkspaceAndWait("managed-workspace", 1_000);
    assert.deepEqual(signals, [
      [-child.pty.pid, "SIGHUP"],
      [-child.pty.pid, "SIGKILL"],
    ]);
  },
);

test(
  "a shell that exits on hangup is never sent SIGKILL",
  { skip: process.platform === "win32" },
  async () => {
    const owner = ownerState();
    const child = fakePty();
    const signals: NodeJS.Signals[] = [];
    const service = new TerminalService({
      prepareSpawnHelper: async () => undefined,
      spawnPty: (() => child.pty) as typeof spawn,
      killGraceMs: 10,
      sessionHasMembers: async () => false,
      signalProcess: (_target, signal) => {
        signals.push(signal);
        if (signal === "SIGHUP") queueMicrotask(() => child.emitExit(0, 1));
      },
    });
    await service.create("managed-workspace", "/tmp", owner.owner);
    await service.closeForWorkspaceAndWait("managed-workspace", 1_000);
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.deepEqual(signals, ["SIGHUP"]);
  },
);

test(
  "an exited shell whose session is empty no longer blocks removal if its PID is reused",
  { skip: process.platform === "win32" },
  async () => {
    const owner = ownerState();
    const child = fakePty();
    let pidReused = false;
    const service = new TerminalService({
      prepareSpawnHelper: async () => undefined,
      spawnPty: (() => child.pty) as typeof spawn,
      // Before reuse the session is empty; afterwards an unrelated process leads a session with that PID.
      sessionHasMembers: async () => pidReused,
    });
    await service.create("managed-workspace", "/tmp", owner.owner);
    child.emitExit(0);
    await new Promise<void>((resolve) => setImmediate(resolve));
    pidReused = true;

    await service.closeForWorkspaceAndWait("managed-workspace", 10);
  },
);

test("terminal enforces the per-document session cap and history initialization order", async () => {
  const owner = ownerState();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => fakePty().pty) as typeof spawn,
  });
  for (let index = 0; index < 8; index += 1) {
    await service.create(`workspace-${index}`, "/tmp", owner.owner);
  }
  await assert.rejects(
    service.create("workspace-over-limit", "/tmp", owner.owner),
    /maximum of 8 terminal sessions/u,
  );
  assert.throws(
    () =>
      service.installHistoryStore({
        read: async () => "",
        append: () => undefined,
        flush: async () => undefined,
      }),
    /before opening a terminal/u,
  );
});

test("history flush falls back to one flush per active workspace", async () => {
  const owner = ownerState();
  const flushed: string[] = [];
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => fakePty().pty) as typeof spawn,
    historyStore: {
      read: async () => "",
      append: () => undefined,
      flush: async (workspaceId) => {
        flushed.push(workspaceId);
      },
    },
  });
  await service.create("workspace-1", "/tmp", owner.owner);
  await service.create("workspace-1", "/tmp", owner.owner);
  await service.create("workspace-2", "/tmp", owner.owner);

  await service.flushHistory();
  assert.deepEqual(flushed.sort(), ["workspace-1", "workspace-2"]);
});

test("history flush is a no-op before a history store is installed", async () => {
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
  });

  await assert.doesNotReject(service.flushHistory());
});

test("bursty pty output reaches the renderer in few ordered messages and a bounded replay", async () => {
  const owner = ownerState();
  const child = fakePty();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
  });
  const session = await service.create("workspace-1", "/tmp", owner.owner);
  const lines = Array.from({ length: 5_000 }, (_, index) => `line ${index}\n`);
  for (const line of lines) child.emitData(line);
  await new Promise<void>((resolve) => setTimeout(resolve, 30));

  const data = owner.sent.filter((entry) => entry.channel === "terminal:data");
  const payloads = data.map((entry) => entry.payload as { sequence: number; data: string });
  assert.ok(payloads.length < 10, `sent ${payloads.length} messages for ${lines.length} chunks`);
  assert.equal(payloads.map((payload) => payload.data).join(""), lines.join(""));
  assert.deepEqual(
    payloads.map((payload) => payload.sequence),
    payloads.map((_, index) => index + 1),
  );

  // Large output keeps only the newest replay tail, and the snapshot's
  // sequence covers every chunk already reflected in that tail.
  const big = "x".repeat(150_000);
  child.emitData(big);
  child.emitData(`${big}END`);
  const snapshot = service.snapshot(session.id, owner.owner);
  assert.equal(snapshot.buffer.length, 200_000);
  assert.ok(snapshot.buffer.endsWith("END"));
  const last = owner.sent[owner.sent.length - 1]!.payload as {
    sequence: number;
    data: string;
  };
  assert.equal(snapshot.sequence, last.sequence);
  assert.ok(last.data.endsWith("END"));

  child.emitData("tail\n");
  child.emitExit(0);
  const tailIndex = owner.sent.findIndex(
    (entry) => (entry.payload as { data?: string }).data === "tail\n",
  );
  const exitIndex = owner.sent.findIndex((entry) => entry.channel === "terminal:exit");
  assert.ok(tailIndex >= 0 && tailIndex < exitIndex, "final output precedes exit");
});

test("the foreground name ignores the shell however the platform spells it", () => {
  assert.equal(foregroundCommandName("zsh", "/bin/zsh"), null);
  assert.equal(foregroundCommandName("-zsh", "/bin/zsh"), null);
  assert.equal(foregroundCommandName("/bin/zsh", "/bin/zsh"), null);
  assert.equal(foregroundCommandName("/usr/bin/python3", "/bin/zsh"), "python3");
  assert.equal(foregroundCommandName("npm", "/bin/zsh"), "npm");
  assert.equal(foregroundCommandName("", "/bin/zsh"), null);
  assert.equal(foregroundCommandName(undefined, "/bin/zsh"), null);
});

async function foregroundHarness(t: TestContext) {
  // Polls and the close check's confirm wait advance by tick, so a slow
  // machine cannot merge, split or stretch them.
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout"] });
  const owner = ownerState();
  const child = fakePty();
  const pty = child.pty as unknown as { process: string };
  pty.process = "zsh";
  const foreground: {
    state: ForegroundState | null;
    reads: number;
    queue: Array<ForegroundState | null>;
  } = {
    state: null,
    reads: 0,
    queue: [],
  };
  let onRead: (() => void) | undefined;
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
    shellCandidates: () => ["/bin/zsh"],
    shellIsExecutable: () => true,
    foregroundPollMs: 5,
    readForegroundState: async () => {
      foreground.reads += 1;
      onRead?.();
      return foreground.queue.length > 0 ? foreground.queue.shift()! : foreground.state;
    },
  });
  const session = await service.create("workspace-1", "/tmp", owner.owner);
  const activity = () =>
    owner.sent
      .filter((entry) => entry.channel === "terminal:activity")
      .map((entry) => entry.payload);
  const poll = () => t.mock.timers.tick(5);
  const settle = () => {
    poll();
    poll();
  };
  /** Starts a close check and lets its first reading finish. Boxed, as an async return would wait for it. */
  const startCheck = async () => {
    const result = service.foregroundCommand(session.id, owner.owner);
    await flushAsync();
    return { result };
  };
  /** A whole close check: the first reading, the confirm wait and the second. */
  const check = async () => {
    const { result } = await startCheck();
    t.mock.timers.tick(FOREGROUND_CONFIRM_MS);
    return result;
  };
  const shellState = (extra: Partial<ForegroundState> = {}): ForegroundState => ({
    group: child.pty.pid,
    running: false,
    children: 0,
    cpuMs: 10,
    ...extra,
  });
  const typed = () => service.write(session.id, "ls\r", owner.owner);
  const setOnRead = (listener: (() => void) | undefined) => {
    onRead = listener;
  };
  return {
    owner,
    child,
    pty,
    service,
    session,
    activity,
    poll,
    settle,
    foreground,
    startCheck,
    check,
    shellState,
    typed,
    setOnRead,
  };
}

const FOREGROUND_CONFIRM_MS = 100;

function flushAsync() {
  return new Promise<void>((resolve) => setImmediate(resolve));
}

test("a program in the foreground is reported once, and its end at once", async (t) => {
  const { pty, session, activity, settle } = await foregroundHarness(t);
  settle();
  assert.deepEqual(activity(), []);
  pty.process = "npm";
  settle();
  assert.deepEqual(activity(), [{ sessionId: session.id, command: "npm" }]);
  pty.process = "zsh";
  settle();
  assert.deepEqual(activity(), [
    { sessionId: session.id, command: "npm" },
    { sessionId: session.id, command: null },
  ]);
});

test("a prompt helper seen by only one poll never reaches the tab", async (t) => {
  const { pty, activity, poll, settle } = await foregroundHarness(t);
  pty.process = "git";
  poll();
  pty.process = "zsh";
  settle();
  assert.deepEqual(activity(), []);
});

test("closing reads the foreground program fresh and only for its owner", async (t) => {
  const { owner, pty, service, session } = await foregroundHarness(t);
  pty.process = "vim";
  assert.equal(await service.foregroundCommand(session.id, owner.owner), "vim");
  await assert.rejects(
    service.foregroundCommand(session.id, ownerState("document-2").owner),
    /unavailable/u,
  );
  service.close(session.id, owner.owner);
  await assert.rejects(service.foregroundCommand(session.id, owner.owner), /unavailable/u);
});

test("closing notices a script that runs under the shell's own name", async (t) => {
  const { child, check, foreground, shellState } = await foregroundHarness(t);
  // A program holding the terminal is a process group of its own: one reading is proof.
  foreground.state = shellState({ group: child.pty.pid + 1 });
  assert.equal(await check(), "zsh");
  assert.equal(foreground.reads, 1);
  foreground.state = null;
  assert.equal(await check(), null);
});

test("a close check waits for keystrokes sent before it, so Enter then Close asks", async (t) => {
  const { service, session, owner, startCheck, foreground, shellState } =
    await foregroundHarness(t);
  // Once the Enter lands, the shell starts `x=$(sleep 30)` in its own group.
  foreground.queue.push(shellState(), shellState({ children: 1 }));
  // terminal:write took its place, and its access check is still running.
  const enter = service.input.enter(session.id);
  const { result } = await startCheck();
  assert.equal(foreground.reads, 0, "the check read the shell before the Enter reached it");
  service.write(session.id, "x=$(sleep 30)\r", owner.owner);
  enter.done();
  await flushAsync();
  t.mock.timers.tick(FOREGROUND_CONFIRM_MS);
  assert.equal(await result, "zsh");
});

test("a write refused before it reached the shell does not count as typing for a close check", async (t) => {
  const { service, session, owner, startCheck, foreground, shellState } =
    await foregroundHarness(t);
  foreground.state = shellState({ running: true });
  const refused = service.input.enter(session.id);
  const { result } = await startCheck();
  refused.done();
  assert.equal(await result, null);
  assert.equal(foreground.reads, 1);

  // Refused because access was lost, which closed the terminal: nothing to ask.
  const closing = service.input.enter(session.id);
  const { result: afterClose } = await startCheck();
  service.close(session.id, owner.owner);
  closing.done();
  assert.equal(await afterClose, null);
  assert.equal(foreground.reads, 1);
});

test("a terminal nobody has typed in closes without asking while its shell starts", async (t) => {
  const { child, service, session, owner, check, foreground, shellState, typed } =
    await foregroundHarness(t);
  // Startup files keep the shell busy in its own group: on a CPU, with a
  // `$(...)` child, its CPU time climbing.
  foreground.queue.push(
    shellState({ running: true, children: 1, cpuMs: 10 }),
    shellState({ running: true, children: 1, cpuMs: 60 }),
  );
  assert.equal(await check(), null);
  assert.equal(foreground.reads, 1);

  // Answers the terminal sends to the shell's own queries are not typing.
  for (const report of [
    "\x1b[?62;22c",
    "\x1b[24;1R",
    "\x1b]11;rgb:0000/0000/0000\x1b\\",
    "\x1b[?2004;1$y",
    "\x1b[I",
  ]) {
    service.write(session.id, report, owner.owner);
  }
  foreground.reads = 0;
  foreground.queue.push(
    shellState({ running: true, children: 1, cpuMs: 10 }),
    shellState({ running: true, children: 1, cpuMs: 60 }),
  );
  assert.equal(await check(), null);
  assert.equal(foreground.reads, 1);

  // A program the startup files run in a group of its own still asks.
  foreground.queue.length = 0;
  foreground.state = shellState({ group: child.pty.pid + 1 });
  assert.equal(await check(), "zsh");

  // Once someone types, the same busy shell is their work.
  typed();
  foreground.state = null;
  foreground.queue.push(
    shellState({ running: true, children: 1, cpuMs: 10 }),
    shellState({ running: true, children: 1, cpuMs: 60 }),
  );
  assert.equal(await check(), "zsh");
});

test("closing a shell busy in its own group looks again 100 ms later", async (t) => {
  const { check, startCheck, foreground, shellState, typed } = await foregroundHarness(t);
  typed();
  foreground.queue.push(shellState({ running: true }), shellState({ running: true }));
  const { result } = await startCheck();
  assert.equal(foreground.reads, 1);
  t.mock.timers.tick(FOREGROUND_CONFIRM_MS - 1);
  await flushAsync();
  assert.equal(foreground.reads, 1);
  t.mock.timers.tick(1);
  await flushAsync();
  assert.equal(foreground.reads, 2);
  assert.equal(await result, "zsh");

  // A shell idle at its prompt reads the same twice and closes.
  foreground.queue.push(shellState(), shellState());
  assert.equal(await check(), null);
});

test("closing asks when the interval shows the shell doing work in its own group", async (t) => {
  const { child, check, foreground, shellState, typed } = await foregroundHarness(t);
  typed();
  const cases: Array<[string, ForegroundState | null, ForegroundState | null, string | null]> = [
    ["a `$(...)` subshell still running", shellState(), shellState({ children: 1 }), "zsh"],
    [
      "CPU time spent between readings",
      shellState({ cpuMs: 10 }),
      shellState({ cpuMs: 12 }),
      "zsh",
    ],
    [
      "on a CPU or in a disk wait at the second reading",
      shellState(),
      shellState({ running: true }),
      "zsh",
    ],
    [
      "a program that took the terminal meanwhile",
      shellState(),
      shellState({ group: child.pty.pid + 1 }),
      "zsh",
    ],
    ["on a CPU for the first reading only", shellState({ running: true }), shellState(), null],
    ["a child at the first reading only", shellState({ children: 1 }), shellState(), null],
    ["no second reading", shellState({ running: true }), null, null],
    ["CPU time unknown", shellState({ cpuMs: null }), shellState({ cpuMs: 50 }), null],
  ];
  for (const [label, first, second, expected] of cases) {
    foreground.queue.push(first, second);
    assert.equal(await check(), expected, label);
  }
});

test("closing reports the program that holds the terminal after the wait", async (t) => {
  const { pty, check, foreground, shellState, typed, setOnRead } = await foregroundHarness(t);
  typed();
  foreground.queue.push(shellState({ running: true }), shellState({ group: 4242 }));
  setOnRead(() => {
    if (foreground.reads === 2) pty.process = "vim";
  });
  assert.equal(await check(), "vim");
});

test("a terminal that ends during the close check reads as idle", async (t) => {
  // Closed while waiting: the second reading never runs.
  {
    const { owner, service, session, startCheck, foreground, shellState, typed } =
      await foregroundHarness(t);
    typed();
    foreground.state = shellState({ running: true });
    const { result } = await startCheck();
    service.close(session.id, owner.owner);
    t.mock.timers.tick(FOREGROUND_CONFIRM_MS);
    assert.equal(await result, null);
    assert.equal(foreground.reads, 1);
    t.mock.timers.reset();
  }
  // The shell exits while waiting: the check settles without waiting out the timer.
  {
    const { child, startCheck, foreground, shellState, typed } = await foregroundHarness(t);
    typed();
    foreground.state = shellState({ running: true });
    const { result } = await startCheck();
    let settled: string | null | undefined;
    void result.then((value) => {
      settled = value;
    });
    child.emitExit(0);
    await flushAsync();
    assert.equal(settled, null);
    assert.equal(foreground.reads, 1);
    t.mock.timers.reset();
  }
  // The window goes away while waiting.
  {
    const { owner, startCheck, foreground, shellState, typed } = await foregroundHarness(t);
    typed();
    foreground.state = shellState({ running: true });
    const { result } = await startCheck();
    owner.destroy();
    t.mock.timers.tick(FOREGROUND_CONFIRM_MS);
    assert.equal(await result, null);
    t.mock.timers.reset();
  }
  // Closed during the second reading, as a shell that ignores SIGHUP lingers.
  {
    const { owner, service, session, check, foreground, shellState, typed, setOnRead } =
      await foregroundHarness(t);
    typed();
    foreground.state = shellState({ running: true });
    setOnRead(() => {
      if (foreground.reads === 2) service.close(session.id, owner.owner);
    });
    assert.equal(await check(), null);
    assert.equal(foreground.reads, 2);
  }
});

test("ps output reads as the terminal's group, the shell's state, its live children and its CPU time", () => {
  const table = [
    "  PID  PGID TPGID STAT      TIME",
    "    1     1     0 Ss     0:12.00",
    " 4242  4242  4242 Ss+    0:01.25",
    // A `$(...)` subshell, and its own child: both hold the substitution open.
    " 4300  4242  4242 R+     0:00.00",
    " 4400  4242 S+     0:00.00",
    // `x=$( (sleep 30 &) )`: the subshell is gone and init adopted the sleep,
    // which keeps the shell waiting in its own group.
    " 4500  4242  4242 S+     0:00.00",
    // A reaped-to-be zombie holds nothing open.
    " 4301  4242  4242 Z+     0:00.00",
    // `sleep 30 &` at the prompt: a background job, in a group of its own.
    " 4302  4302  4242 S      0:00.00",
  ].join("\n");
  assert.deepEqual(parseForegroundState(table, 4242), {
    group: 4242,
    running: false,
    children: 3,
    cpuMs: 1250,
  });
  // A disk wait is work too: U on macOS, D on Linux.
  assert.equal(parseForegroundState(" 4242 4242 4242 Us+ 0:00.10", 4242)?.running, true);
  assert.equal(parseForegroundState(" 4242 4242 4242 D+ 00:00:01", 4242)?.running, true);
  assert.equal(parseForegroundState(" 4242 4242 4242 R+ 00:00:01", 4242)?.running, true);
  assert.equal(parseForegroundState(" 4242 4242 4242 I+ 00:00:01", 4242)?.running, false);
  // Linux ps counts whole seconds, with hours and days.
  assert.equal(parseForegroundState(" 4242 4242 4242 S+ 01:02:03", 4242)?.cpuMs, 3_723_000);
  assert.equal(parseForegroundState(" 4242 4242 4242 S+ 1-00:00:00", 4242)?.cpuMs, 86_400_000);
  assert.equal(parseForegroundState(" 4242 4242 4242 S+ ?", 4242)?.cpuMs, null);
  // Sandboxed kernels such as gVisor report group 0, which reads as unknown.
  assert.equal(parseForegroundState(" 4242 4242 0 S 0:00.00", 4242), null);
  assert.equal(parseForegroundState(" 4242 4242 -1 S 0:00.00", 4242), null);
  assert.equal(parseForegroundState(" 4243 4243 4243 S 0:00.00", 4242), null);
  assert.equal(parseForegroundState("", 4242), null);
});

test("Linux /proc stat reads as the process's CPU time", () => {
  // Fields after the name: state, then utime and stime at the 12th and 13th.
  const rest = "S 1 4242 4242 34816 4242 4194304 1000 0 0 0 125 25 0 0 20 0 1 0 100 0 0";
  assert.equal(parseProcStatCpuMs(`4242 (zsh) ${rest}`), 1500);
  assert.equal(parseProcStatCpuMs(`4242 (my (odd) shell) ${rest}`), 1500);
  assert.equal(parseProcStatCpuMs("4242 (zsh"), null);
  assert.equal(parseProcStatCpuMs("4242 (zsh) S 1"), null);
});

test("the foreground state comes from ps, with Linux CPU time from /proc", async () => {
  const row = " 4242  4242  4242 Ss+  00:00:01";
  const procStat =
    "4242 (bash) S 1 4242 4242 34816 4242 4194304 1000 0 0 0 125 25 0 0 20 0 1 0 100 0 0";
  const errno = (code: string) => Object.assign(new Error(code), { code });
  const io = (platform: NodeJS.Platform, ps: string | null, stat: () => Promise<string>) => ({
    platform,
    ps: async () => ps,
    procStat: async (pid: number) => {
      assert.equal(pid, 4242);
      return stat();
    },
  });
  const linuxState = { group: 4242, running: false, children: 0 };

  // macOS ps counts hundredths, so it answers alone.
  const mac = await readForegroundState(
    4242,
    io("darwin", " 4242 4242 4242 S+ 0:00.50", () => {
      throw new Error("/proc read on macOS");
    }),
  );
  assert.deepEqual(mac, {
    group: 4242,
    running: false,
    children: 0,
    cpuMs: 500,
  });
  assert.deepEqual(
    await readForegroundState(
      4242,
      io("linux", row, async () => procStat),
    ),
    { ...linuxState, cpuMs: 1500 },
  );
  // An unreadable /proc leaves CPU time unknown; the rest of the reading stands.
  assert.deepEqual(
    await readForegroundState(
      4242,
      io("linux", row, async () => Promise.reject(errno("EACCES"))),
    ),
    {
      ...linuxState,
      cpuMs: null,
    },
  );
  // A shell that exited after ps ran is gone: its stale reading must not say busy.
  for (const code of ["ENOENT", "ESRCH"]) {
    const busyRow = " 4242  4242  4242 R+  00:00:01";
    assert.equal(
      await readForegroundState(
        4242,
        io("linux", busyRow, async () => Promise.reject(errno(code))),
      ),
      null,
    );
  }
  // ps failed, or the shell is not in its table.
  assert.equal(
    await readForegroundState(
      4242,
      io("linux", null, async () => procStat),
    ),
    null,
  );
  assert.equal(
    await readForegroundState(
      4242,
      io("linux", " 1 1 0 Ss 0:00.00", async () => procStat),
    ),
    null,
  );
});

test("the system ps answers for a process that is gone as unknown", async () => {
  // A pid above any kernel's limit: the real ps runs and lists no such process.
  assert.equal(await readForegroundState(2 ** 31 - 1), null);
});

test("a closed PTY reads as idle instead of throwing", async (t) => {
  const { owner, child, service, session } = await foregroundHarness(t);
  Object.defineProperty(child.pty, "process", {
    get() {
      throw new Error("ioctl failed");
    },
  });
  assert.equal(await service.foregroundCommand(session.id, owner.owner), null);
});

test("an exited shell stops being polled", async (t) => {
  const { child, pty, activity, settle } = await foregroundHarness(t);
  child.emitExit(0);
  pty.process = "npm";
  settle();
  assert.deepEqual(activity(), []);
});

test("an opened terminal counts once, and one that could not start counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const owner = ownerState();
  const child = fakePty();
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
  });
  await service.create("workspace-1", "/tmp", owner.owner);
  assert.deepEqual(sent, [{ event: "terminal_opened", props: {} }]);
  child.emitExit(0);
  await service.closeForWorkspaceAndWait("workspace-1", 10);

  sent.length = 0;
  const leaving = ownerState("document-2", 43);
  const refused = fakePty();
  const stopped = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => {
      leaving.destroy();
      return refused.pty;
    }) as typeof spawn,
  });
  await assert.rejects(stopped.create("workspace-1", "/tmp", leaving.owner));
  refused.emitExit(0);
  await stopped.closeForWorkspaceAndWait("workspace-1", 10);
  assert.deepEqual(sent, []);
});

test("a session's input is written in the order it arrived, even when an earlier write's check finishes last", async () => {
  const order = new TerminalInputOrder();
  const written: string[] = [];
  // What the terminal:write handler does: check, wait for its turn, write.
  const write = async (sessionId: string, data: string, check: Promise<void>) => {
    const place = order.enter(sessionId);
    try {
      await check;
      await place.previous;
      written.push(`${sessionId}:${data}`);
    } finally {
      place.done();
    }
  };
  const slowCheck = deferred();
  const e = write("one", "E", slowCheck.promise);
  const c = write("one", "C", Promise.resolve());
  await write("two", "x", Promise.resolve());
  assert.deepEqual(written, ["two:x"], "another session's input is not held back");
  slowCheck.resolve();
  await Promise.all([e, c]);
  assert.deepEqual(written, ["two:x", "one:E", "one:C"]);

  // Refused input holds nothing back.
  const refused = write("one", "!", Promise.reject(new Error("The workspace is changing.")));
  await write("one", "K", Promise.resolve());
  await assert.rejects(refused, /workspace is changing/u);
  assert.deepEqual(written, ["two:x", "one:E", "one:C", "one:K"]);
});

test("foregroundTimer pauses when no owner window is active and resumes/polls promptly on restore or write", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout"] });
  let active = false;
  let procName = "zsh";
  let procReads = 0;
  let activityListener: (() => void) | undefined;
  let activityListenersRemoved = 0;
  const stableOwner = ownerState();
  const child = fakePty();
  Object.defineProperty(child.pty, "process", {
    configurable: true,
    get: () => {
      procReads += 1;
      return procName;
    },
  });
  const owner: RendererDocumentOwner = {
    ...stableOwner.owner,
    isActive: () => active,
    onActivityChanged: (listener) => {
      activityListener = listener;
      return () => {
        activityListenersRemoved += 1;
        activityListener = undefined;
      };
    },
  };
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    spawnPty: (() => child.pty) as typeof spawn,
    shellCandidates: () => ["/bin/zsh"],
    foregroundPollMs: 1_000,
  });

  const info = await service.create("workspace-1", "/tmp", owner);
  // Inactive owner at creation must not spin interval polls.
  t.mock.timers.tick(5_000);
  assert.equal(procReads, 0);

  // Writing while blurred performs one immediate foreground check without starting interval polling.
  procName = "/usr/bin/python3";
  service.write(info.id, "python3\r", owner);
  assert.equal(procReads, 1);
  t.mock.timers.tick(5_000);
  assert.equal(procReads, 1);

  // Focus/visibility restore starts polling and performs an immediate check, settling on the second read.
  active = true;
  activityListener?.();
  assert.equal(procReads, 2);
  const activities = () =>
    stableOwner.sent
      .filter((entry) => entry.channel === "terminal:activity")
      .map((entry) => entry.payload as { sessionId: string; command: string | null });
  assert.deepEqual(activities(), [{ sessionId: info.id, command: "python3" }]);

  // Interval ticks continue polling while active.
  t.mock.timers.tick(1_000);
  assert.equal(procReads, 3);

  // Blurring pauses interval polling again.
  active = false;
  activityListener?.();
  t.mock.timers.tick(5_000);
  assert.equal(procReads, 3);

  // Closing the session removes the activity listener cleanly.
  service.close(info.id, owner);
  child.emitExit(0);
  assert.equal(activityListenersRemoved, 1);
});

function createFakeDaemon(initialInstanceId = "fake-instance-1") {
  let instanceId = initialInstanceId;
  let nextId = 1;
  let nextPid = 50_000;
  let handoffAdopted = false;
  let handoffPrepared = 0;
  let shutdownCalled = 0;
  let createError: Error | null = null;
  const processes = new Map<number, DaemonProcessInfo>();
  const checkpoints = new Map<number, Buffer>();
  const pendingReplays = new Map<number, Buffer>();
  let nextCreateReplay: Buffer | null = null;
  const subscribers = new Map<number, Set<DaemonSubscribeInput>>();
  const inputs: Array<{ id: number; data: string }> = [];
  const resizes: Array<{
    id: number;
    cols: number;
    rows: number;
    attachmentId?: string;
  }> = [];
  const terminated: number[] = [];

  const daemon: OpencodePtyDaemonClient = {
    getInstanceId: () => instanceId,
    adoptHandoffIfPresent: async () => {
      handoffAdopted = true;
      return true;
    },
    createPty: async (options) => {
      if (createError) throw createError;
      const id = nextId++;
      const pid = nextPid++;
      const initialReplay = nextCreateReplay;
      nextCreateReplay = null;
      const record: DaemonProcessInfo = {
        id,
        mode: "pty",
        group_id: options.groupId,
        command: [options.program, ...options.args],
        cwd: options.cwd,
        pid,
        lifecycle: { status: "running" },
        output_head: 0,
        output_tail: initialReplay?.length ?? 0,
        started_at: Date.now(),
        pty: {
          title: options.title,
          user_title: null,
          cols: options.cols,
          rows: options.rows,
          foreground_process: null,
        },
      };
      processes.set(id, record);
      checkpoints.set(id, initialReplay ? Buffer.from(initialReplay) : Buffer.alloc(0));
      if (initialReplay) {
        pendingReplays.set(id, Buffer.from(initialReplay));
      }
      return record;
    },
    listPtys: async (groupId) =>
      [...processes.values()].filter((p) => !groupId || p.group_id === groupId),
    getPty: async (id) => processes.get(id) ?? null,
    input: async (id, _attachmentId, _cols, _rows, data) => {
      inputs.push({ id, data: data.toString("utf8") });
    },
    resize: async (id, cols, rows, attachmentId) => {
      resizes.push({ id, cols, rows, attachmentId });
      const proc = processes.get(id);
      if (proc?.pty) {
        processes.set(id, { ...proc, pty: { ...proc.pty, cols, rows } });
      }
    },
    snapshot: async (id): Promise<DaemonSnapshotResult> => {
      const proc = processes.get(id);
      if (!proc) throw new Error(`Unknown PTY ${id}`);
      const checkpoint = checkpoints.get(id) ?? Buffer.alloc(0);
      return {
        process: proc,
        text: checkpoint.toString("utf8"),
        checkpoint,
        cursorX: 0,
        cursorY: 0,
      };
    },
    subscribe: async (id, input): Promise<DaemonAttachment> => {
      const proc = processes.get(id);
      if (!proc) throw new Error(`Unknown PTY ${id}`);
      const set = subscribers.get(id) ?? new Set<DaemonSubscribeInput>();
      set.add(input);
      subscribers.set(id, set);
      const replayData = pendingReplays.get(id) ?? Buffer.alloc(0);
      pendingReplays.delete(id);
      return {
        process: proc,
        role: input.role,
        generation: 1,
        replay: {
          requestedOffset: input.cursor,
          availableOffset: 0,
          endOffset: proc.output_tail,
          truncated: false,
          data: replayData,
        },
        activate: () => {},
        detach: () => {
          set.delete(input);
        },
      };
    },
    terminate: async (id) => {
      terminated.push(id);
      const proc = processes.get(id);
      if (proc) {
        processes.set(id, {
          ...proc,
          lifecycle: { status: "exited", exit_code: 0 },
        });
      }
      const event: DaemonStreamEvent = {
        type: "exited",
        exitCode: 0,
        signal: null,
        finalOffset: proc?.output_tail ?? 0,
      };
      for (const h of [...(subscribers.get(id) ?? [])]) {
        h.onEvent(event);
        h.onEnd();
      }
    },
    prepareHandoff: async (): Promise<DaemonHandoffDescriptor | null> => {
      handoffPrepared += 1;
      return {
        version: 1,
        directory: "/tmp/fake-daemon",
        instanceId,
        ticket: "fake-ticket",
        expiresAt: Date.now() + 120_000,
      };
    },
    shutdown: async () => {
      shutdownCalled += 1;
      for (const [id, proc] of [...processes.entries()]) {
        processes.set(id, {
          ...proc,
          lifecycle: { status: "exited", exit_code: 0 },
        });
      }
    },
  };

  return {
    daemon,
    processes,
    checkpoints,
    inputs,
    resizes,
    terminated,
    setCreateError: (err: Error | null) => {
      createError = err;
    },
    setNextCreateReplay: (text: string) => {
      nextCreateReplay = Buffer.from(text, "utf8");
    },
    setPendingReplay: (id: number, text: string) => {
      pendingReplays.set(id, Buffer.from(text, "utf8"));
    },
    restartFreshDaemon: (newInstanceId: string) => {
      instanceId = newInstanceId;
      nextId = 1;
      processes.clear();
      checkpoints.clear();
      pendingReplays.clear();
      subscribers.clear();
    },
    wasHandoffAdopted: () => handoffAdopted,
    handoffPreparedCount: () => handoffPrepared,
    shutdownCount: () => shutdownCalled,
    emitOutput: (id: number, text: string) => {
      const buf = Buffer.from(text, "utf8");
      const prev = checkpoints.get(id) ?? Buffer.alloc(0);
      const next = Buffer.concat([prev, buf]);
      checkpoints.set(id, next);
      const proc = processes.get(id);
      if (proc) {
        processes.set(id, { ...proc, output_tail: next.length });
      }
      const event: DaemonStreamEvent = {
        type: "output",
        start: prev.length,
        end: next.length,
        data: buf,
      };
      for (const h of [...(subscribers.get(id) ?? [])]) {
        h.onEvent(event);
      }
    },
    emitForeground: (id: number, foregroundProcess: string | null) => {
      const proc = processes.get(id);
      if (proc?.pty) {
        processes.set(id, {
          ...proc,
          pty: { ...proc.pty, foreground_process: foregroundProcess },
        });
      }
      const event: DaemonStreamEvent = {
        type: "foreground_process_changed",
        process: foregroundProcess,
      };
      for (const h of [...(subscribers.get(id) ?? [])]) {
        h.onEvent(event);
      }
    },
  };
}

function daemonPtyNumber(sessionId: string): number {
  const parsed = parseDaemonSessionId(sessionId);
  assert.ok(parsed, `Expected daemon session id, got ${sessionId}`);
  return parsed.daemonPtyId;
}

test("daemon-backed terminal creates, streams output, handles foreground events, resizes, and closes cleanly", async () => {
  const fake = createFakeDaemon();
  const observed: Array<{ workspaceId: string; data: string }> = [];
  const owner = ownerState("doc-daemon-1", 101);
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
    spawnPty: (() => {
      throw new Error("node-pty should not be used when daemon is healthy");
    }) as typeof spawn,
  });
  service.installDaemon(fake.daemon);
  service.setOutputObserver((workspaceId, data) => observed.push({ workspaceId, data }));
  assert.equal(await service.adoptHandoff(), true);
  assert.equal(fake.wasHandoffAdopted(), true);

  const info = await service.create("ws-daemon", "/tmp", owner.owner);
  assert.ok(info.id.startsWith("pty-"));
  assert.equal(info.workspaceId, "ws-daemon");
  assert.equal(service.shellPids().length, 1);

  const daemonId = daemonPtyNumber(info.id);
  fake.emitOutput(daemonId, "hello from daemon\r\n");
  await new Promise((r) => setTimeout(r, 40));

  const snap = service.snapshot(info.id, owner.owner);
  assert.match(snap.buffer, /hello from daemon/u);
  assert.equal(observed.length, 1);
  assert.equal(observed[0]?.workspaceId, "ws-daemon");

  await service.write(info.id, "ls -la\r", owner.owner);
  assert.deepEqual(fake.inputs, [{ id: daemonId, data: "ls -la\r" }]);

  await service.resize(info.id, 140, 40, owner.owner);
  assert.equal(fake.resizes[0]?.cols, 140);
  assert.equal(fake.resizes[0]?.rows, 40);

  fake.emitForeground(daemonId, "/usr/bin/vite");
  assert.equal(await service.foregroundCommand(info.id, owner.owner), "vite");
  assert.ok(
    owner.sent.some(
      (entry) =>
        entry.channel === "terminal:activity" &&
        (entry.payload as { command: string | null }).command === "vite",
    ),
  );

  fake.emitForeground(daemonId, "/bin/sh");
  assert.equal(await service.foregroundCommand(info.id, owner.owner), null);

  service.close(info.id, owner.owner);
  await new Promise((r) => setTimeout(r, 10));
  assert.deepEqual(fake.terminated, [daemonId]);
  assert.ok(owner.sent.some((entry) => entry.channel === "terminal:exit"));
});

test("renderer reload or crash detaches daemon PTY without killing it, and reattaches with VT checkpoint", async () => {
  const fake = createFakeDaemon();
  const owner1 = ownerState("doc-1", 201);
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
  });
  service.installDaemon(fake.daemon);

  const info = await service.create("ws-reload", "/tmp", owner1.owner);
  const daemonId = daemonPtyNumber(info.id);
  fake.emitOutput(daemonId, "dev server ready on :5173\r\n");

  // Simulate renderer reload / crash: detachForWebContents must NOT terminate daemon PTY.
  service.detachForWebContents(owner1.owner.id);
  assert.equal(fake.terminated.length, 0);

  // Also verify surviving sessions can be listed.
  const surviving = await service.listForWorkspace("ws-reload");
  assert.equal(surviving.length, 1);
  assert.equal(surviving[0]?.id, info.id);

  // Reattach from a fresh renderer document.
  const owner2 = ownerState("doc-2", 202);
  const attached = await service.attach(info.id, "ws-reload", owner2.owner);
  assert.equal(attached.session.id, info.id);
  assert.match(attached.snapshot.buffer, /dev server ready on :5173/u);

  // Subsequent live output flows to owner2.
  fake.emitOutput(daemonId, "GET / 200 OK\r\n");
  await new Promise((r) => setTimeout(r, 40));
  assert.match(service.snapshot(info.id, owner2.owner).buffer, /GET \/ 200 OK/u);

  // Invalid attach requests fail cleanly.
  await assert.rejects(() => service.attach("not-a-daemon-id", "ws-reload", owner2.owner));
  await assert.rejects(() => service.attach(info.id, "wrong-workspace", owner2.owner));
  owner2.destroy();
  await assert.rejects(() => service.attach(info.id, "ws-reload", owner2.owner));
  assert.equal(fake.terminated.length, 0);
});

test("closeForWorkspaceAndWait terminates detached daemon PTYs, while prepareRestartHandoff preserves them and shutdown stops daemon", async () => {
  const fake = createFakeDaemon();
  const owner = ownerState("doc-ws", 301);
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
  });
  service.installDaemon(fake.daemon);

  const info = await service.create("ws-cleanup", "/tmp", owner.owner);
  const daemonId = daemonPtyNumber(info.id);
  service.detachForWebContents(owner.owner.id);

  await service.closeForWorkspaceAndWait("ws-cleanup");
  assert.deepEqual(fake.terminated, [daemonId]);

  // Restart handoff preserves daemon PTYs; full quit shutdown stops daemon.
  const info2 = await service.create("ws-handoff", "/tmp", owner.owner);
  const handoff = await service.prepareRestartHandoff();
  assert.equal(handoff?.ticket, "fake-ticket");
  assert.equal(fake.handoffPreparedCount(), 1);
  assert.equal(fake.shutdownCount(), 0);
  assert.equal((await service.listForWorkspace("ws-handoff")).length, 1);

  await service.shutdown();
  assert.equal(fake.shutdownCount(), 1);
  assert.equal((await service.listForWorkspace("ws-handoff")).length, 0);
  void info2;
});

test("daemon startup or protocol failure falls back cleanly to in-process node-pty with diagnostics", async () => {
  const fake = createFakeDaemon();
  fake.setCreateError(
    new OpencodePtyDaemonError(
      "protocol",
      "opencode-pty daemon protocol mismatch: expected 9, got 8",
    ),
  );
  const fallbacks: unknown[] = [];
  const child = fakePty(77_777);
  const owner = ownerState("doc-fallback", 401);
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
    spawnPty: (() => child.pty) as typeof spawn,
  });
  service.installDaemon(fake.daemon, (error) => fallbacks.push(error));

  const info = await service.create("ws-fallback", "/tmp", owner.owner);
  assert.ok(!info.id.startsWith("pty-"));
  assert.equal(fallbacks.length, 1);
  assert.match(String(fallbacks[0]), /protocol mismatch/u);

  service.write(info.id, "echo hi\r", owner.owner);
  assert.deepEqual(child.writes, ["echo hi\r"]);
  service.close(info.id, owner.owner);
  assert.equal(child.killed(), true);
});

test("daemon helpers behave cleanly without a daemon and when reattaching or closing a workspace", async () => {
  const plain = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
  });
  const owner = ownerState("doc-plain", 501);
  assert.equal(await plain.adoptHandoff(), false);
  assert.deepEqual(await plain.listForWorkspace("ws-none"), []);
  await assert.rejects(() => plain.attach("pty-inst:1", "ws-none", owner.owner));
  assert.equal(await plain.prepareRestartHandoff(), null);
  await plain.shutdown();

  const fake = createFakeDaemon();
  plain.installDaemon(fake.daemon);
  const info = await plain.create("ws-close", "/tmp", owner.owner);
  const detached = await plain.create("ws-close", "/tmp", owner.owner);
  const alreadyExited = await plain.create("ws-close", "/tmp", owner.owner);
  const owner2 = ownerState("doc-plain-2", 502);
  // Reattaching an already-attached session detaches the previous owner cleanly.
  const reattached = await plain.attach(info.id, "ws-close", owner2.owner);
  assert.equal(reattached.session.id, info.id);
  // foregroundCommand reads daemon process state directly.
  assert.equal(await plain.foregroundCommand(info.id, owner2.owner), null);
  // Invalid attach requests are rejected.
  await assert.rejects(() => plain.attach("not-a-daemon-id", "ws-close", owner2.owner));
  await assert.rejects(() => plain.attach(info.id, "ws-other", owner2.owner));
  // Detach one running PTY and close one PTY before closeForWorkspace.
  plain.detachForWebContents(owner.owner.id);
  await fake.daemon.terminate(daemonPtyNumber(alreadyExited.id));
  const terminatedBeforeWorkspaceClose = fake.terminated.length;
  plain.closeForWorkspace("ws-close");
  await new Promise((r) => setTimeout(r, 10));
  // Terminates the attached PTY and the detached running PTY once each (not twice, not the exited one).
  const workspaceTerminations = fake.terminated.slice(terminatedBeforeWorkspaceClose);
  assert.deepEqual(
    [...workspaceTerminations].sort((a, b) => a - b),
    [daemonPtyNumber(info.id), daemonPtyNumber(detached.id)],
  );
});

test("createDaemonSession forwards non-empty pre-subscribe replay before live output", async () => {
  const fake = createFakeDaemon("inst-replay");
  fake.setNextCreateReplay("SHELL_BANNER\r\n$ ");
  const persisted: string[] = [];
  const observed: string[] = [];
  const historyStore: TerminalHistoryStoreLike = {
    read: async () => "",
    append: (_ws, data) => persisted.push(data),
    flush: async () => undefined,
  };
  const owner = ownerState("doc-replay", 601);
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
    historyStore,
  });
  service.installDaemon(fake.daemon);
  service.setOutputObserver((_ws, data) => observed.push(data));

  const info = await service.create("ws-replay", "/tmp", owner.owner);
  fake.emitOutput(daemonPtyNumber(info.id), "live-after-subscribe\r\n");

  const snap = service.snapshot(info.id, owner.owner);
  assert.equal(snap.buffer, "SHELL_BANNER\r\n$ live-after-subscribe\r\n");
  assert.deepEqual(persisted, ["SHELL_BANNER\r\n$ ", "live-after-subscribe\r\n"]);
  assert.deepEqual(observed, ["SHELL_BANNER\r\n$ ", "live-after-subscribe\r\n"]);
});

test("detach closes node-pty fallback sessions and detaches daemon sessions without exhausting the 8-session cap across workspaces", async () => {
  // 1. node-pty fallback session: detach terminates it cleanly (no orphan leak).
  const fallbackChild = fakePty(88_001);
  const owner = ownerState("doc-switch", 701);
  const fallbackService = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
    spawnPty: (() => fallbackChild.pty) as typeof spawn,
  });
  const fbSession = await fallbackService.create("ws-fb", "/tmp", owner.owner);
  assert.equal(fallbackService.shellPids().length, 1);
  fallbackService.detach(fbSession.id, owner.owner);
  assert.equal(fallbackChild.killed(), true);
  assert.equal(fallbackService.shellPids().length, 0);
  // Detaching an unknown/already-detached session is a safe no-op.
  fallbackService.detach(fbSession.id, owner.owner);

  // 2. Daemon sessions across 10 workspaces: detaching on workspace switch keeps
  // every daemon PTY alive while freeing the per-document 8-session cap.
  const fake = createFakeDaemon("inst-cap");
  const daemonService = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
  });
  daemonService.installDaemon(fake.daemon);

  const createdIds: Array<{ workspaceId: string; id: string }> = [];
  for (let i = 0; i < 10; i += 1) {
    const ws = `ws-${i}`;
    const info = await daemonService.create(ws, "/tmp", owner.owner);
    createdIds.push({ workspaceId: ws, id: info.id });
    // Simulate workspace switch: detach active workspace session.
    daemonService.detach(info.id, owner.owner);
  }
  assert.equal(fake.terminated.length, 0, "daemon PTYs must remain alive after workspace switch");

  // Reattaching back to the first workspace succeeds cleanly.
  const first = createdIds[0]!;
  const reattached = await daemonService.attach(first.id, first.workspaceId, owner.owner);
  assert.equal(reattached.session.id, first.id);

  // Still enforces the 8-session cap when 8 sessions remain attached concurrently.
  for (let i = 1; i < 8; i += 1) {
    await daemonService.create(first.workspaceId, "/tmp", owner.owner);
  }
  await assert.rejects(
    daemonService.create(first.workspaceId, "/tmp", owner.owner),
    /maximum of 8 terminal sessions/u,
  );
  const second = createdIds[1]!;
  await assert.rejects(
    daemonService.attach(second.id, second.workspaceId, owner.owner),
    /maximum of 8 terminal sessions/u,
  );
});

test("reattach merges persisted scrollback ahead of checkpoint without duplicating overlap or wiping scrollback", async () => {
  assert.equal(mergeRestoredScrollback("", "live"), "live");
  assert.equal(mergeRestoredScrollback("hist", ""), "hist");
  assert.equal(mergeRestoredScrollback("hist", "\x1b[3J"), "hist");
  assert.equal(
    mergeRestoredScrollback("line1\nline2\n", "line2\nline3\n"),
    "line1\nline2\nline3\n",
  );
  assert.equal(mergeRestoredScrollback("line1\nline2\n", "line2\n"), "line1\nline2\n");
  assert.equal(
    mergeRestoredScrollback("old-scrollback\r\n", "\x1b[3J\x1b[Hcurrent-screen\r\n"),
    "old-scrollback\r\n\x1b[Hcurrent-screen\r\n",
  );

  const fake = createFakeDaemon("inst-scrollback");
  const stored = new Map<string, string>([["ws-hist", "prior-line-1\r\n$ npm run dev\r\n"]]);
  const historyStore: TerminalHistoryStoreLike = {
    read: async (ws) => stored.get(ws) ?? "",
    append: (ws, data) => stored.set(ws, `${stored.get(ws) ?? ""}${data}`),
    flush: async () => undefined,
  };
  const owner1 = ownerState("doc-hist-1", 801);
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
    historyStore,
  });
  service.installDaemon(fake.daemon);

  const info = await service.create("ws-hist", "/tmp", owner1.owner);
  const ptyId = daemonPtyNumber(info.id);
  fake.checkpoints.set(
    ptyId,
    Buffer.from("\x1b[3J$ npm run dev\r\nListening on :3000\r\n", "utf8"),
  );
  service.detach(info.id, owner1.owner);

  // Also simulate bytes emitted between snapshot and subscribe.
  fake.setPendingReplay(ptyId, "Ready in 42ms\r\n");
  const owner2 = ownerState("doc-hist-2", 802);
  const attached = await service.attach(info.id, "ws-hist", owner2.owner);
  assert.equal(
    attached.snapshot.buffer,
    "prior-line-1\r\n$ npm run dev\r\nListening on :3000\r\nReady in 42ms\r\n",
  );
  assert.ok(!attached.snapshot.buffer.includes("\x1b[3J"));
});

test("daemon session IDs include daemon instance_id so a restarted daemon never collides with stale IDs", async () => {
  const fake = createFakeDaemon("daemon-instance-A");
  const owner = ownerState("doc-inst", 901);
  const service = new TerminalService({
    prepareSpawnHelper: async () => undefined,
    shellCandidates: () => ["/bin/sh"],
    shellIsExecutable: () => true,
  });
  service.installDaemon(fake.daemon);

  const first = await service.create("ws-inst", "/tmp", owner.owner);
  assert.equal(first.id, "pty-daemon-instance-A:1");
  service.detach(first.id, owner.owner);

  // Daemon crashes/restarts fresh with a new instance_id that also assigns PTY #1.
  fake.restartFreshDaemon("daemon-instance-B");
  const second = await service.create("ws-inst", "/tmp", owner.owner);
  assert.equal(second.id, "pty-daemon-instance-B:1");
  assert.notEqual(second.id, first.id);

  // Stale session ID from instance A must never attach to instance B's PTY #1.
  await assert.rejects(() => service.attach(first.id, "ws-inst", owner.owner), /unavailable/u);
});
