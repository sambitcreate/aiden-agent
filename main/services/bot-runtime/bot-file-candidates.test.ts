import assert from "node:assert/strict";
import fsPromises from "node:fs/promises";
import * as fs from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import { createBotOwnWrites } from "../bot-routine-events/own-writes.js";
import { ForegroundReadOperations } from "../foreground-read-scope.js";
import { botFileCandidates } from "./bot-file-candidates.js";
import type { BotToolCandidate } from "./bot-tool-assembly.js";
import type { BotToolCall } from "./tool-adapter.js";
import { createBotRunAccess } from "./bot-run-access.js";

const BOT = "bot-1";

async function folder(): Promise<string> {
  return fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-bot-file-candidates-")));
}

function call(requestIds: readonly (string | undefined)[]): BotToolCall {
  return { runRequestIds: async () => requestIds } as unknown as BotToolCall;
}

async function write(
  candidates: BotToolCandidate[],
  requestIds: readonly (string | undefined)[],
  file: string,
) {
  const candidate = candidates.find(({ tool }) => tool.name === "write_file");
  assert.ok(candidate?.bind);
  await candidate.bind(call(requestIds)).execute("w", { path: file, content: "out" });
}

test("a routine run's file writes are journaled even though the registry built the attended tools", async () => {
  const root = await folder();
  try {
    const journal = createBotOwnWrites();
    const since = Date.now();
    // As production builds them: without a turn, so not a routine build.
    const candidates = botFileCandidates([{ id: "home", label: "Bot folder", root }], {
      routine: false,
      recordOwnWrite: (written) => journal.record(BOT, written),
    });

    await write(candidates, ["routine:r1:event:e1"], "report.md");
    await write(candidates, ["chat:1"], "notes.md");

    assert.equal(await fs.readFile(path.join(root, "report.md"), "utf8"), "out");
    // The journal holds the version the routine's write left, as the folder watch reads it.
    const report = await fs.stat(path.join(root, "report.md"));
    assert.deepEqual(journal.writtenSince(BOT, path.join(root, "report.md"), since), {
      mtimeMs: report.mtimeMs,
      size: report.size,
    });
    assert.equal(journal.writtenSince(BOT, path.join(root, "notes.md"), since), undefined);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("bound file tools resolve only their calling run's late grant", async () => {
  const root = await folder();
  try {
    const store = createBotRunAccess({ now: () => 1 });
    const stat = await fs.stat(root, { bigint: true });
    store.grant(BOT, {
      requestIds: ["r1"],
      target: "folder",
      key: root,
      root,
      label: "Folder",
      identity: { device: String(stat.dev), inode: String(stat.ino) },
      policyRevision: "rev1",
      access: "write",
      owner: { kind: "access", id: "wait" },
      grantedAt: 1,
      expiresAt: 100,
    });
    const candidates = botFileCandidates([{ id: "home", label: "Bot folder", root }], {
      routine: false,
      recordOwnWrite: () => {},
      runAccess: {
        resolve: async (call) => store.location(BOT, await call.runRequestIds!(), "rev1"),
      },
    });
    const tool = candidates.find(({ tool }) => tool.name === "write_file")!;
    await tool.bind!(call(["r1"])).execute("w", {
      path: "yes.txt",
      content: "yes",
      location: "run.access",
    });
    await assert.rejects(
      tool.bind!(call(["r2"])).execute("w", {
        path: "no.txt",
        content: "no",
        location: "run.access",
      }),
      /Ask with request_access first/u,
    );
    assert.equal(await fs.readFile(path.join(root, "yes.txt"), "utf8"), "yes");
    await assert.rejects(fs.access(path.join(root, "no.txt")));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("botFileCandidates threads ownerKey so a stalled Bot read fences only that Bot", async (t) => {
  const rootA = await folder();
  const rootB = await folder();
  const fileA = path.join(rootA, "stalled.txt");
  const fileB = path.join(rootB, "healthy.txt");
  await Promise.all([fs.writeFile(fileA, "bot-a-data"), fs.writeFile(fileB, "bot-b-data")]);

  const scope = new ForegroundReadOperations(4);
  const originalOpen = fsPromises.open;
  let resolveEntered!: () => void;
  let resolveRelease!: () => void;
  let resolveClosed!: () => void;
  const entered = new Promise<void>((res) => {
    resolveEntered = res;
  });
  const release = new Promise<void>((res) => {
    resolveRelease = res;
  });
  const closed = new Promise<void>((res) => {
    resolveClosed = res;
  });
  let closes = 0;

  try {
    t.mock.method(fsPromises, "open", async (...args: Parameters<typeof originalOpen>) => {
      const openedPath = String(args[0]);
      const handle = await originalOpen(...args);
      if (openedPath === fileA || path.resolve(openedPath) === fileA) {
        const origClose = handle.close.bind(handle);
        handle.close = async () => {
          closes += 1;
          await origClose();
          resolveClosed();
        };
        resolveEntered();
        await release;
      }
      return handle;
    });
    syncBuiltinESMExports();

    const candidatesA = botFileCandidates([{ id: "home", label: "Bot A", root: rootA }], {
      routine: false,
      recordOwnWrite: () => {},
      ownerKey: "bot:a",
      foregroundReads: scope,
      readTimeoutMs: 40,
    });
    const candidatesB = botFileCandidates([{ id: "home", label: "Bot B", root: rootB }], {
      routine: false,
      recordOwnWrite: () => {},
      ownerKey: "bot:b",
      foregroundReads: scope,
      readTimeoutMs: 5_000,
    });

    const readA = candidatesA.find(({ tool }) => tool.name === "read_file")!;
    const readB = candidatesB.find(({ tool }) => tool.name === "read_file")!;

    const callA = readA.bind!(call(["chat:a1"])).execute("r-a1", { path: "stalled.txt" });
    await entered;
    await assert.rejects(callA, /Timed out reading file/u);
    assert.equal(closes, 0);

    // Bot A retry fails fast while its stalled read is pending.
    await assert.rejects(
      readA.bind!(call(["chat:a2"])).execute("r-a2", { path: "stalled.txt" }),
      /still stalled/u,
    );

    // Bot B reads its own folder normally.
    const resB = await readB.bind!(call(["chat:b1"])).execute("r-b1", { path: "healthy.txt" });
    const textB = resB.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("");
    assert.equal(textB, "bot-b-data");

    // Releasing Bot A's stalled open closes its FD and lifts Bot A's fence.
    resolveRelease();
    await closed;
    assert.equal(closes, 1);
    await new Promise<void>((resolve) => setImmediate(resolve));

    t.mock.restoreAll();
    syncBuiltinESMExports();

    const recovered = await readA.bind!(call(["chat:a3"])).execute("r-a3", { path: "stalled.txt" });
    const recoveredText = recovered.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("");
    assert.equal(recoveredText, "bot-a-data");
  } finally {
    resolveRelease();
    t.mock.restoreAll();
    syncBuiltinESMExports();
    await Promise.all([
      fs.rm(rootA, { recursive: true, force: true }),
      fs.rm(rootB, { recursive: true, force: true }),
    ]);
  }
});
