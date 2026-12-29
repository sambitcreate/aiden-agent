import assert from "node:assert/strict";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { after, test } from "node:test";
import { pathToFileURL } from "node:url";
import { BACKGROUND_CONTEXT } from "@earendil-works/chord/context";
import { AssistantEntry, createRegistry, LiveDoc } from "@earendil-works/pi-durable";
import { fauxAssistantMessage } from "@earendil-works/pi-ai/providers/faux";
import {
  BOT_ROUTINES_DIR,
  BOT_SESSION_FILE,
  BOT_SQLITE_MAX_PAGE_COUNT,
  botDirectoryName,
  createBotHarnessHost,
  isBotHarnessHostUnavailable,
  routineDirectoryName,
  type BotHarnessHost,
  type BotHarnessHostOptions,
} from "./harness-host.js";
import { runSqlitePreflightCheck } from "./sqlite-preflight-client.js";
import { spawnHarnessChild } from "./test-support/child.js";
import {
  createFauxModels,
  FAUX_MODEL_REF,
  slowAnswer,
  waitFor,
  type FauxModels,
} from "./test-support/faux.js";
import {
  OPENROUTER_ATTRIBUTION_HEADERS,
  recordingOpenRouter,
} from "../openrouter-recording-test-support.js";

const ctx = BACKGROUND_CONTEXT;
const roots: string[] = [];
function tempProfile(): string {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-bot-host-"));
  roots.push(root);
  return root;
}
after(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
});

async function hostFor(
  profileDir: string,
  fauxModels: FauxModels,
  extra: Partial<BotHarnessHostOptions> = {},
): Promise<BotHarnessHost> {
  const host = await createBotHarnessHost({
    profileDir,
    buildRegistry: () => createRegistry(),
    models: fauxModels.models,
    ...extra,
  });
  assert.ok(!isBotHarnessHostUnavailable(host), "profile lock should be free");
  return host;
}

test("(a) the root conversation survives close and reopen", async () => {
  const profile = tempProfile();
  const fauxModels = createFauxModels([fauxAssistantMessage("hi there")]);
  const host = await hostFor(profile, fauxModels);
  try {
    const first = await host.open("bot-a");
    const raw = new DatabaseSync(path.join(profile, "bots", "bot-a", BOT_SESSION_FILE));
    assert.equal(raw.prepare("PRAGMA auto_vacuum").get()?.auto_vacuum, 2);
    raw.close();
    await first.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    const submission = await first.conversation.submit({ type: "input", content: "hello" }, ctx);
    assert.equal((await submission.wait(ctx)).status, "done");
    await host.close("bot-a");
    assert.equal(host.isOpen("bot-a"), false);

    const second = await host.open("bot-a");
    assert.equal(second.conversation.id, first.conversation.id);
    const view = await second.conversation.context(ctx);
    const answers = view.entries.filter((entry) => entry.kind === AssistantEntry.kind);
    assert.equal(answers.length, 1, "the earlier answer is still in the reopened conversation");
  } finally {
    await host.shutdown();
  }
});

test("(a2) an idle harness closes by itself and reopens mid-conversation", async () => {
  const profile = tempProfile();
  const fauxModels = createFauxModels([fauxAssistantMessage("one"), fauxAssistantMessage("two")]);
  const host = await hostFor(profile, fauxModels, { idleCloseMs: 50 });
  try {
    const { conversation } = await host.open("bot-idle");
    await conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    await (await conversation.submit({ type: "input", content: "first" }, ctx)).wait(ctx);
    await waitFor(() => !host.isOpen("bot-idle"), { what: "idle close" });

    const reopened = await host.open("bot-idle");
    await (await reopened.conversation.submit({ type: "input", content: "second" }, ctx)).wait(ctx);
    const view = await reopened.conversation.context(ctx);
    assert.deepEqual(
      view.entries.filter((entry) => entry.kind === "pi.user").length,
      2,
      "both turns are in one conversation",
    );
    assert.equal(fauxModels.calls(), 2);
  } finally {
    await host.shutdown();
  }
});

test("open waits for an overlapping close and returns a usable new session", async () => {
  const profile = tempProfile();
  const host = await hostFor(profile, createFauxModels());
  const first = await host.open("bot-overlap");
  const originalClose = first.harness.close.bind(first.harness);
  let closeStarted!: () => void;
  let finishClose!: () => void;
  const entered = new Promise<void>((resolve) => {
    closeStarted = resolve;
  });
  const gate = new Promise<void>((resolve) => {
    finishClose = resolve;
  });
  first.harness.close = async (context) => {
    closeStarted();
    await gate;
    return originalClose(context);
  };
  const closing = host.close("bot-overlap");
  try {
    await entered;
    let reopened = false;
    const reopening = host.open("bot-overlap").then((result) => {
      reopened = true;
      return result;
    });
    await Promise.resolve();
    assert.equal(reopened, false, "open must wait for the old session to close");
    finishClose();
    await closing;
    const second = await reopening;
    assert.notEqual(second.harness, first.harness);
    assert.equal(second.conversation.id, first.conversation.id);
    await second.conversation.context(ctx);
  } finally {
    finishClose();
    await closing.catch(() => undefined);
    await host.shutdown();
  }
});

test("failed close retains the profile guard and open retries teardown", async () => {
  const profile = tempProfile();
  const host = await hostFor(profile, createFauxModels());
  const first = await host.open("bot-close-retry");
  const originalClose = first.harness.close.bind(first.harness);
  let attempts = 0;
  first.harness.close = async (context) => {
    if (++attempts === 1) throw new Error("teardown failed");
    return originalClose(context);
  };
  try {
    await assert.rejects(host.close("bot-close-retry"), /teardown failed/);
    const contender = spawnHarnessChild("lock", [path.join(profile, "bots")]);
    try {
      assert.equal(JSON.parse(await contender.waitFor("LOCK")).ok, false);
    } finally {
      await contender.kill();
    }
    const reopened = await host.open("bot-close-retry");
    assert.notEqual(reopened.harness, first.harness);
    await reopened.conversation.context(ctx);
  } finally {
    await host.shutdown();
  }
});

test("(b) after SIGKILL mid-stream the scan reports the Bot without calling the provider", async () => {
  const profile = tempProfile();
  const child = spawnHarnessChild("stream", [profile, "bot:killed", "req-1"]);
  const submissionId = await child.waitFor("STREAMING");
  await child.kill();

  const fauxModels = createFauxModels([fauxAssistantMessage("should never be requested")]);
  const host = await hostFor(profile, fauxModels);
  try {
    const interrupted = await host.interruptedBots();
    assert.deepEqual(interrupted, [{ botId: "bot:killed", submissionId }]);
    // Give a wrongly started scheduler time to reach the provider.
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(fauxModels.calls(), 0, "the scan must not resume the interrupted turn");
    const inspection = await host.inspect("bot:killed");
    assert.equal(inspection.scheduling, "paused");
  } finally {
    await host.shutdown();
  }
});

// Since Pi Durable 1.5 a model request cut off by a crash is not resent on
// open: it counts as a failed attempt under the Bot's retry policy, so a
// fast backoff keeps these tests quick.
const QUICK_RETRY = { enabled: true, maxRetries: 5, baseDelayMs: 1, maxAgentDelayMs: 10 };

test("(b1) a turn cut off by a crash runs again when the person resumes it", async () => {
  const profile = tempProfile();
  const first = spawnHarnessChild("stream", [profile, "bot:looping", "req-1"]);
  await first.waitFor("STREAMING");
  await first.kill();

  const fauxModels = createFauxModels([fauxAssistantMessage("finally answered")]);
  const host = await hostFor(profile, fauxModels, { settings: { retry: QUICK_RETRY } });
  try {
    const { harness, conversation } = await host.open("bot:looping");
    assert.equal((await harness.inspect(ctx)).scheduling, "paused");
    harness.resume();
    await waitFor(() => fauxModels.calls() > 0, { what: "the resumed turn to reach the provider" });
    await waitFor(async () => (await harness.inspect(ctx)).submissions.length === 0, {
      what: "the resumed turn to finish",
    });
    const live = await harness.snapshot(LiveDoc, conversation.id, ctx);
    assert.equal(live?.runFailure, undefined);
  } finally {
    await host.shutdown();
  }
});

test("(b1b) a turn cut off by a crash with no retry left ends as interrupted, and the Bot takes the next message", async () => {
  const profile = tempProfile();
  const first = spawnHarnessChild("stream", [profile, "bot:spent", "req-1"]);
  await first.waitFor("STREAMING");
  await first.kill();

  const fauxModels = createFauxModels([fauxAssistantMessage("next answer")]);
  const host = await hostFor(profile, fauxModels, {
    settings: { retry: { ...QUICK_RETRY, maxRetries: 0 } },
  });
  try {
    const { harness, conversation } = await host.open("bot:spent");
    harness.resume();
    await waitFor(async () => (await harness.inspect(ctx)).submissions.length === 0, {
      what: "the cut-off turn to end",
    });
    assert.equal(fauxModels.calls(), 0, "the cut-off request is not sent again");
    const live = await harness.snapshot(LiveDoc, conversation.id, ctx);
    assert.equal(live?.runFailure?.reason, "interrupted");

    const next = await conversation.submit({ type: "input", content: "are you there?" }, ctx);
    assert.equal((await next.wait(ctx)).status, "done");
    assert.equal(fauxModels.calls(), 1);
  } finally {
    await host.shutdown();
  }
});

test("a Bot's requests to OpenRouter carry no pi attribution headers", async (t) => {
  const router = await recordingOpenRouter(t);
  const host = await createBotHarnessHost({
    profileDir: tempProfile(),
    buildRegistry: () => createRegistry(),
    models: router.models,
  });
  assert.ok(!isBotHarnessHostUnavailable(host), "profile lock should be free");
  try {
    const { conversation } = await host.open("bot-router");
    await conversation.configure(
      { model: { provider: router.model.provider, modelId: router.model.id } },
      ctx,
    );
    const submission = await conversation.submit({ type: "input", content: "hello" }, ctx);
    assert.equal((await submission.wait(ctx)).status, "done");
  } finally {
    await host.shutdown();
  }
  assert.ok(router.requests.length > 0);
  assert.deepEqual(
    OPENROUTER_ATTRIBUTION_HEADERS.filter((header) =>
      router.requests.some((request) => header in request),
    ),
    [],
  );
});

test("(b2) the scan closes Bots that have nothing to recover", async () => {
  const profile = tempProfile();
  const fauxModels = createFauxModels([fauxAssistantMessage("done")]);
  const first = await hostFor(profile, fauxModels);
  const { conversation } = await first.open("bot-calm");
  await conversation.configure({ model: FAUX_MODEL_REF }, ctx);
  await (await conversation.submit({ type: "input", content: "hi" }, ctx)).wait(ctx);
  await first.shutdown();

  const host = await hostFor(profile, createFauxModels());
  try {
    assert.deepEqual(await host.interruptedBots(), []);
    assert.equal(host.isOpen("bot-calm"), false);
  } finally {
    await host.shutdown();
  }
});

test("(c) destroy during a live stream aborts it and removes the Bot directory", async () => {
  const profile = tempProfile();
  const fauxModels = createFauxModels([slowAnswer(), fauxAssistantMessage("never")], {
    tokensPerSecond: 40,
  });
  const host = await hostFor(profile, fauxModels);
  try {
    const { conversation } = await host.open("bot-doomed");
    await conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    const submission = await conversation.submit({ type: "input", content: "go" }, ctx);
    await waitFor(
      async () => (await submission.status(ctx)).status === "placed" && fauxModels.calls() === 1,
      {
        what: "stream start",
      },
    );

    await host.destroy("bot-doomed");
    assert.equal(existsSync(path.join(profile, "bots", "bot-doomed")), false);
    assert.equal(host.isOpen("bot-doomed"), false);

    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(fauxModels.calls(), 1, "no further provider requests after delete");
    assert.equal(
      existsSync(path.join(profile, "bots", "bot-doomed")),
      false,
      "nothing reopened the files",
    );
    await assert.rejects(host.open("bot-doomed"), /deleted/u);
  } finally {
    await host.shutdown();
  }
});

test("(c2) suspend during a live stream leaves the turn placed and paused, with no further provider calls", async () => {
  const profile = tempProfile();
  const fauxModels = createFauxModels([slowAnswer(), fauxAssistantMessage("after resume")], {
    tokensPerSecond: 40,
  });
  const host = await hostFor(profile, fauxModels);
  try {
    const { conversation } = await host.open("bot-suspended");
    await conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    const submission = await conversation.submit({ type: "input", content: "go" }, ctx);
    await waitFor(
      async () => (await submission.status(ctx)).status === "placed" && fauxModels.calls() === 1,
      {
        what: "stream start",
      },
    );

    assert.equal(await host.suspend("bot-suspended"), "closed");
    assert.equal(host.isOpen("bot-suspended"), false);

    const inspection = await host.inspect("bot-suspended");
    assert.equal(inspection.scheduling, "paused");
    assert.deepEqual(
      inspection.submissions.filter((record) => record.type === "input").map((record) => record.id),
      [submission.id],
      "the interrupted turn is still there for Resume",
    );
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(fauxModels.calls(), 1, "a suspended Bot makes no provider request");
    assert.equal(existsSync(path.join(profile, "bots", "bot-suspended", BOT_SESSION_FILE)), true);
  } finally {
    await host.shutdown();
  }
});

test("(c3) suspend of a Bot that is not open reports not_open", async () => {
  const host = await hostFor(tempProfile(), createFauxModels());
  try {
    assert.equal(await host.suspend("bot-cold"), "not_open");
    assert.equal(host.isOpen("bot-cold"), false);
  } finally {
    await host.shutdown();
  }
});

test("(c4) suspend gives up within its bound when a close hangs, and the close keeps going", async () => {
  const profile = tempProfile();
  const reports: unknown[] = [];
  const host = await hostFor(profile, createFauxModels(), {
    onReport: (_botId, error) => reports.push(error),
  });
  const first = await host.open("bot-stuck");
  const originalClose = first.harness.close.bind(first.harness);
  let finishClose!: () => void;
  const gate = new Promise<void>((resolve) => {
    finishClose = resolve;
  });
  first.harness.close = async (context) => {
    await gate;
    return originalClose(context);
  };
  try {
    const started = Date.now();
    assert.equal(await host.suspend("bot-stuck", 150), "timed_out");
    assert.ok(Date.now() - started < 2_000, "suspend returned within its bound");
    assert.equal(reports.length, 1, "the hung close is reported");

    let reopened = false;
    const reopening = host.open("bot-stuck").then((result) => {
      reopened = true;
      return result;
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal(reopened, false, "a reopen waits for the close that is still running");
    finishClose();
    const second = await reopening;
    assert.notEqual(second.harness, first.harness);
    assert.equal(second.conversation.id, first.conversation.id);
  } finally {
    finishClose();
    await host.shutdown();
  }
});

test("(d) sweepOrphans removes directories with no known Bot", async () => {
  const profile = tempProfile();
  const host = await hostFor(profile, createFauxModels());
  try {
    await host.open("bot:known");
    mkdirSync(path.join(profile, "bots", "bot-orphan"), { recursive: true });
    writeFileSync(path.join(profile, "bots", "bot-orphan", BOT_SESSION_FILE), "");
    const removed = await host.sweepOrphans(new Set(["bot:known"]));
    assert.deepEqual(removed, ["bot-orphan"]);
    assert.deepEqual(readdirSync(path.join(profile, "bots")).sort(), [
      "bot~3aknown",
      "runtime.lease.lock",
      "runtime.lock",
    ]);
  } finally {
    await host.shutdown();
  }
});

test("(e) a second host in another process is refused and touches nothing", async () => {
  const profile = tempProfile();
  const host = await hostFor(profile, createFauxModels());
  const child = spawnHarnessChild("host", [profile]);
  try {
    await host.open("bot-held");
    const before = readdirSync(path.join(profile, "bots")).sort();
    assert.deepEqual(JSON.parse(await child.waitFor("HOST")), {
      unavailable: "held_by_live_process",
    });
    assert.deepEqual(readdirSync(path.join(profile, "bots")).sort(), before);
  } finally {
    await child.kill();
    await host.shutdown();
  }
});

test("(e2) the profile is available again after shutdown", async () => {
  const profile = tempProfile();
  const host = await hostFor(profile, createFauxModels());
  await host.shutdown();
  const child = spawnHarnessChild("host", [profile]);
  try {
    assert.deepEqual(JSON.parse(await child.waitFor("HOST")), { ok: true });
  } finally {
    await child.kill();
  }
});

test("a shut down host cannot delete a replacement host's Bot", async () => {
  const profile = tempProfile();
  const oldHost = await hostFor(profile, createFauxModels());
  await oldHost.shutdown();
  const replacement = await hostFor(profile, createFauxModels());
  try {
    await replacement.open("bot-replacement");
    const session = path.join(profile, "bots", "bot-replacement", BOT_SESSION_FILE);
    assert.equal(existsSync(session), true);
    await assert.rejects(oldHost.destroy("bot-replacement"), /shut down/);
    await assert.rejects(oldHost.sweepOrphans(new Set()), /shut down/);
    await assert.rejects(oldHost.close("bot-replacement"), /shut down/);
    assert.throws(() => oldHost.touch("bot-replacement"), /shut down/);
    assert.equal(existsSync(session), true);
    assert.equal(replacement.isOpen("bot-replacement"), true);
  } finally {
    await replacement.shutdown();
  }
});

test("shutdown holds the profile guard until an admitted inspection finishes", async () => {
  const profile = tempProfile();
  const host = await hostFor(profile, createFauxModels());
  const entry = await host.open("bot-inspected");
  const inspect = entry.harness.inspect.bind(entry.harness);
  let started!: () => void;
  let resume!: () => void;
  const entered = new Promise<void>((resolve) => {
    started = resolve;
  });
  const gate = new Promise<void>((resolve) => {
    resume = resolve;
  });
  entry.harness.inspect = async (context) => {
    started();
    await gate;
    return inspect(context);
  };
  const pending = host.inspect("bot-inspected");
  await entered;
  const shutdown = host.shutdown();
  const contender = spawnHarnessChild("lock", [path.join(profile, "bots")]);
  try {
    assert.equal(JSON.parse(await contender.waitFor("LOCK")).ok, false);
  } finally {
    resume();
    await contender.kill();
  }
  await pending;
  await shutdown;
  const replacement = await hostFor(profile, createFauxModels());
  await replacement.shutdown();
});

test("(f) a corrupt session file is moved aside and a fresh conversation opens", async () => {
  const profile = tempProfile();
  const dir = path.join(profile, "bots", "bot-corrupt");
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, BOT_SESSION_FILE), "not a database at all ".repeat(100));
  const fauxModels = createFauxModels([fauxAssistantMessage("fresh")]);
  const host = await hostFor(profile, fauxModels, { now: () => 1_700_000_000_000 });
  try {
    const opened = await host.open("bot-corrupt");
    assert.equal(opened.recoveredCorruptFile, `${BOT_SESSION_FILE}.corrupt-1700000000000`);
    assert.ok(existsSync(path.join(dir, `${BOT_SESSION_FILE}.corrupt-1700000000000`)));
    await opened.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    const settled = await (
      await opened.conversation.submit({ type: "input", content: "hi" }, ctx)
    ).wait(ctx);
    assert.equal(settled.status, "done");

    // The notice is one-time.
    const again = await host.open("bot-corrupt");
    assert.equal(again.recoveredCorruptFile, undefined);
  } finally {
    await host.shutdown();
  }
});

test("(g) a storage failure drops the failed session, reports it, and the Bot reopens with its history", async () => {
  const profile = tempProfile();
  const fauxModels = createFauxModels([
    fauxAssistantMessage("before"),
    fauxAssistantMessage("after"),
  ]);
  const reports: unknown[] = [];
  const host = await hostFor(profile, fauxModels, {
    onReport: (_botId, error) => reports.push(error),
  });
  try {
    const first = await host.open("bot-fail");
    await first.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    await (await first.conversation.submit({ type: "input", content: "one" }, ctx)).wait(ctx);

    // Another connection holds the write lock past SQLite's busy timeout, so the next commit throws.
    const blocker = new DatabaseSync(path.join(profile, "bots", "bot-fail", BOT_SESSION_FILE));
    try {
      blocker.exec("BEGIN EXCLUSIVE");
      await assert.rejects(first.conversation.submit({ type: "input", content: "lost" }, ctx));
      await waitFor(() => !host.isOpen("bot-fail"), {
        what: "failed session eviction",
        timeoutMs: 15_000,
      });
    } finally {
      blocker.exec("ROLLBACK");
      blocker.close();
    }
    assert.equal(reports.length > 0, true, "the storage failure reaches onReport");

    const reopened = await host.open("bot-fail");
    assert.notEqual(reopened.harness, first.harness, "a fresh session replaces the failed one");
    assert.equal(reopened.conversation.id, first.conversation.id);
    await (await reopened.conversation.submit({ type: "input", content: "two" }, ctx)).wait(ctx);
    const view = await reopened.conversation.context(ctx);
    assert.deepEqual(
      view.entries.filter((entry) => entry.kind === "pi.user").length,
      2,
      "committed history survives; the failed submission was never committed",
    );
  } finally {
    await host.shutdown();
  }
});

test("open rejects ids that are not a single safe path segment", async () => {
  const host = await hostFor(tempProfile(), createFauxModels());
  try {
    await assert.rejects(host.open("../escape"), /Invalid Bot id/u);
    await assert.rejects(host.open(""), /Invalid Bot id/u);
  } finally {
    await host.shutdown();
  }
});

test("interruptedBots returns all healthy interrupted bots when one bot directory has a permission error", async () => {
  const profile = tempProfile();
  const childA = spawnHarnessChild("stream", [profile, "bot:healthy-a", "req-a"]);
  const submissionA = await childA.waitFor("STREAMING");
  await childA.kill();

  const childB = spawnHarnessChild("stream", [profile, "bot:healthy-b", "req-b"]);
  const submissionB = await childB.waitFor("STREAMING");
  await childB.kill();

  const unreadableDir = path.join(profile, "bots", botDirectoryName("bot:unreadable"));
  const unreadableSession = path.join(unreadableDir, BOT_SESSION_FILE);
  mkdirSync(unreadableDir, { recursive: true });
  writeFileSync(unreadableSession, "placeholder");
  chmodSync(unreadableDir, 0o000);

  const reports: Array<{ botId: string; error: unknown }> = [];
  const host = await hostFor(profile, createFauxModels(), {
    onReport: (botId, error) => reports.push({ botId, error }),
  });
  try {
    const interrupted = await host.interruptedBots();
    assert.deepEqual(
      interrupted.sort((a, b) => a.botId.localeCompare(b.botId)),
      [
        { botId: "bot:healthy-a", submissionId: submissionA },
        { botId: "bot:healthy-b", submissionId: submissionB },
      ],
    );
    assert.ok(
      reports.some((report) => report.botId === "bot:unreadable"),
      "the permission error is reported for the unreadable bot",
    );
  } finally {
    chmodSync(unreadableDir, 0o700);
    await host.shutdown();
  }
  assert.equal(
    existsSync(unreadableSession),
    true,
    "a permission error must not quarantine the database file as corrupt",
  );
});

test("interruptedBots quarantines a session.sqlite failing PRAGMA quick_check(20) in the worker without aborting startup recovery", async () => {
  const profile = tempProfile();
  const healthyChild = spawnHarnessChild("stream", [profile, "bot:healthy-qc", "req-qc"]);
  const submissionId = await healthyChild.waitFor("STREAMING");
  await healthyChild.kill();

  // Build a real SQLite database with a valid header, then corrupt a B-tree
  // payload page so opening the file succeeds but `PRAGMA quick_check(20)` fails.
  const corruptDir = path.join(profile, "bots", botDirectoryName("bot:silent-corrupt"));
  const corruptFile = path.join(corruptDir, BOT_SESSION_FILE);
  mkdirSync(corruptDir, { recursive: true });
  const db = new DatabaseSync(corruptFile);
  db.exec(
    "PRAGMA page_size = 4096; PRAGMA journal_mode = DELETE; CREATE TABLE payload (id INTEGER PRIMARY KEY, body TEXT);",
  );
  const insert = db.prepare("INSERT INTO payload (body) VALUES (?)");
  for (let i = 0; i < 40; i += 1) insert.run(`row-${i}-${"x".repeat(400)}`);
  db.close();

  const bytes = Buffer.from(readFileSync(corruptFile));
  assert.ok(bytes.length >= 8192, "database should span multiple pages");
  // Preserve the 100-byte SQLite header on page 1; corrupt B-tree page 2.
  bytes.fill(0xff, 4096, 4200);
  writeFileSync(corruptFile, bytes);

  const preflightBefore = await runSqlitePreflightCheck(corruptFile);
  assert.equal(preflightBefore.ok, false);
  assert.equal(preflightBefore.kind, "corrupt");

  const reports: Array<{ botId: string; error: unknown }> = [];
  const host = await hostFor(profile, createFauxModels(), {
    now: () => 1_700_000_000_123,
    onReport: (botId, error) => reports.push({ botId, error }),
  });
  try {
    const interrupted = await host.interruptedBots();
    assert.deepEqual(interrupted, [{ botId: "bot:healthy-qc", submissionId }]);
    assert.equal(
      existsSync(path.join(corruptDir, `${BOT_SESSION_FILE}.corrupt-1700000000123`)),
      true,
      "the corrupt database was moved aside via moveCorruptAside",
    );
    const preflightAfter = await runSqlitePreflightCheck(corruptFile);
    assert.deepEqual(preflightAfter, { ok: true });
    assert.equal(reports.length, 1, "quarantining a corrupt session surfaces a warning");
    assert.equal(reports[0]?.botId, "bot:silent-corrupt");
    assert.match(String(reports[0]?.error), /moved aside/u);
  } finally {
    await host.shutdown();
  }
});

test("openHarness applies PRAGMA trusted_schema = OFF and PRAGMA max_page_count without breaking pi-durable operations", async () => {
  const profile = tempProfile();
  const fauxModels = createFauxModels([
    fauxAssistantMessage("first reply"),
    fauxAssistantMessage("second reply"),
  ]);
  const host = await hostFor(profile, fauxModels);
  try {
    const first = await host.open("bot-hardened");
    await first.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    const settled = await (
      await first.conversation.submit({ type: "input", content: "hello hardened" }, ctx)
    ).wait(ctx);
    assert.equal(settled.status, "done");
    await host.close("bot-hardened");

    // Verify pi-durable's schema user_version was not overwritten and stays intact across reopen.
    const dbPath = path.join(profile, "bots", "bot-hardened", BOT_SESSION_FILE);
    const inspectDb = new DatabaseSync(dbPath);
    const userVersionBefore = inspectDb.prepare("PRAGMA user_version").get()?.user_version;
    inspectDb.close();
    assert.equal(typeof userVersionBefore, "number");
    assert.ok(BOT_SQLITE_MAX_PAGE_COUNT > 0);

    const reopened = await host.open("bot-hardened");
    const second = await (
      await reopened.conversation.submit({ type: "input", content: "follow up" }, ctx)
    ).wait(ctx);
    assert.equal(second.status, "done");
    await host.close("bot-hardened");

    const inspectAfter = new DatabaseSync(dbPath);
    assert.equal(
      inspectAfter.prepare("PRAGMA user_version").get()?.user_version,
      userVersionBefore,
    );
    // Attach a trigger referencing a virtual table (pragma_table_list) to the entries table.
    // Under `PRAGMA trusted_schema = OFF`, SQLite rejects executing this trigger on writes.
    const entriesTable = inspectAfter
      .prepare(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name LIKE '%entries%' LIMIT 1",
      )
      .get() as { name?: string } | undefined;
    assert.ok(entriesTable?.name, "pi-durable entries table should exist");
    inspectAfter.exec(
      `CREATE TRIGGER test_untrusted_trigger AFTER INSERT ON "${entriesTable.name}" BEGIN SELECT name FROM pragma_table_list; END;`,
    );
    inspectAfter.close();

    const hardenedAgain = await host.open("bot-hardened");
    await assert.rejects(
      hardenedAgain.conversation.submit({ type: "input", content: "trigger check" }, ctx),
      /unsafe use of virtual table/u,
      "PRAGMA trusted_schema = OFF must block unsafe virtual tables in schema triggers",
    );
  } finally {
    await host.shutdown();
  }

  // Verify PRAGMA max_page_count is enforced on the live Harness SQLite connection.
  const boundedProfile = tempProfile();
  const boundedHost = await hostFor(boundedProfile, createFauxModels(), {
    sqliteMaxPageCount: 40,
  });
  try {
    const opened = await boundedHost.open("bot-bounded");
    await opened.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    await assert.rejects(
      opened.conversation.submit({ type: "input", content: "x".repeat(200_000) }, ctx),
      (error: unknown) => {
        const messages: string[] = [];
        const nested =
          error !== null && typeof error === "object"
            ? (error as { errors?: unknown }).errors
            : undefined;
        if (Array.isArray(nested)) {
          for (const inner of nested) {
            messages.push(inner instanceof Error ? inner.message : String(inner));
          }
        }
        messages.push(error instanceof Error ? error.message : String(error));
        return messages.some((message) => /database or disk is full/iu.test(message));
      },
      "PRAGMA max_page_count must bound database growth on the live Harness connection",
    );
  } finally {
    await boundedHost.shutdown();
  }
});

test("opening an existing Bot database already above max_page_count raises its limit instead of failing writes", async () => {
  const profile = tempProfile();
  const dir = path.join(profile, "bots", botDirectoryName("bot-over-cap"));
  mkdirSync(dir, { recursive: true });
  const dbPath = path.join(dir, BOT_SESSION_FILE);
  const db = new DatabaseSync(dbPath);
  db.exec(
    "PRAGMA page_size = 4096; PRAGMA journal_mode = DELETE; CREATE TABLE filler (id INTEGER PRIMARY KEY, body TEXT);",
  );
  const insert = db.prepare("INSERT INTO filler (body) VALUES (?)");
  for (let index = 0; index < 240; index += 1) insert.run("x".repeat(1000));
  const pageCountBefore = Number(db.prepare("PRAGMA page_count").get()?.page_count);
  db.close();
  assert.ok(pageCountBefore > 40, "fixture database should already exceed the configured cap");
  const host = await hostFor(profile, createFauxModels([fauxAssistantMessage("still writable")]), {
    sqliteMaxPageCount: 40,
  });
  try {
    const opened = await host.open("bot-over-cap");
    await opened.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    const settled = await (
      await opened.conversation.submit({ type: "input", content: "still writable" }, ctx)
    ).wait(ctx);
    assert.equal(settled.status, "done");
    const inspect = new DatabaseSync(dbPath);
    const maxPageCount = Number(inspect.prepare("PRAGMA max_page_count").get()?.max_page_count);
    const pageCountAfter = Number(inspect.prepare("PRAGMA page_count").get()?.page_count);
    inspect.close();
    assert.ok(maxPageCount > pageCountBefore, "existing over-cap database keeps growth headroom");
    assert.ok(pageCountAfter > pageCountBefore, "the write grew the existing database");
  } finally {
    await host.shutdown();
  }
});

test("a delayed scan-time corrupt verdict does not quarantine a session database recovered meanwhile", async () => {
  const profile = tempProfile();
  const corruptDir = path.join(profile, "bots", botDirectoryName("bot:stale-corrupt"));
  const corruptFile = path.join(corruptDir, BOT_SESSION_FILE);
  mkdirSync(corruptDir, { recursive: true });
  const db = new DatabaseSync(corruptFile);
  db.exec(
    "PRAGMA page_size = 4096; PRAGMA journal_mode = DELETE; CREATE TABLE payload (id INTEGER PRIMARY KEY, body TEXT);",
  );
  const insert = db.prepare("INSERT INTO payload (body) VALUES (?)");
  for (let index = 0; index < 40; index += 1) insert.run(`row-${index}-${"x".repeat(400)}`);
  db.close();
  const bytes = Buffer.from(readFileSync(corruptFile));
  bytes.fill(0xff, 4096, 4200);
  writeFileSync(corruptFile, bytes);

  const marker = path.join(profile, "first-preflight.started");
  const workerFile = path.join(profile, "delayed-corrupt-worker.mjs");
  writeFileSync(
    workerFile,
    `
import { closeSync, openSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { parentPort, workerData } from "node:worker_threads";
const { dbPath } = workerData;
let first = false;
try {
  const fd = openSync(${JSON.stringify(marker)}, "wx");
  closeSync(fd);
  first = true;
} catch {}
let message;
let database;
try {
  database = new DatabaseSync(dbPath, { readOnly: true });
  const rows = database.prepare("PRAGMA quick_check(20)").all();
  const ok = rows.length === 1 && rows[0]?.quick_check === "ok";
  message = ok
    ? { ok: true }
    : { ok: false, kind: "corrupt", reason: rows.map((row) => String(row?.quick_check ?? "")).join("; ") || "quick_check failed" };
} catch (error) {
  const text = error instanceof Error ? error.message : String(error);
  const corrupt = error?.errcode === 11 || error?.errcode === 26 || /malformed|not a database/iu.test(text);
  message = corrupt
    ? { ok: false, kind: "corrupt", reason: text }
    : { ok: false, kind: "error", message: text };
} finally {
  try {
    database?.close();
  } catch {}
}
if (first) setTimeout(() => parentPort?.postMessage(message), 800);
else parentPort?.postMessage(message);
`,
  );
  let stamp = 1;
  const host = await hostFor(profile, createFauxModels(), {
    now: () => 1_700_000_000_000 + stamp++,
    sqlitePreflight: { workerUrl: pathToFileURL(workerFile), timeoutMs: 5_000 },
  });
  try {
    const scan = host.interruptedBots();
    await waitFor(() => existsSync(marker), { what: "scan preflight worker to start" });
    // While the scan's corrupt verdict is still in flight, recover the session.
    const opened = await host.open("bot:stale-corrupt");
    assert.ok(opened.conversation.id, "the Bot opened after recovering the corrupt file");
    await host.close("bot:stale-corrupt");
    assert.deepEqual(await scan, []);
    const entries = readdirSync(corruptDir);
    assert.deepEqual(
      entries.filter((name) => name.includes(".corrupt-")),
      [`${BOT_SESSION_FILE}.corrupt-1700000000001`],
      "only the original corrupt database was quarantined; the healthy replacement survived",
    );
    assert.equal(existsSync(corruptFile), true);
    assert.deepEqual(await runSqlitePreflightCheck(corruptFile), { ok: true });
  } finally {
    await host.shutdown();
  }
});

test("interruptedBots isolates worker timeouts and crashes, reports via onReport, and enforces bounded concurrency", async () => {
  const profile = tempProfile();
  const healthyChild = spawnHarnessChild("stream", [profile, "bot:worker-ok", "req-ok"]);
  const submissionId = await healthyChild.waitFor("STREAMING");
  await healthyChild.kill();

  for (const id of [
    "bot:worker-timeout",
    "bot:worker-crash",
    "bot:worker-idle-1",
    "bot:worker-idle-2",
  ]) {
    const dir = path.join(profile, "bots", botDirectoryName(id));
    mkdirSync(dir, { recursive: true });
    const db = new DatabaseSync(path.join(dir, BOT_SESSION_FILE));
    db.close();
  }

  const concurrencyLog = path.join(profile, "concurrency.log");
  const testWorkerFile = path.join(profile, "test-preflight-worker.mjs");
  writeFileSync(
    testWorkerFile,
    `
import { appendFileSync } from "node:fs";
import { parentPort, workerData } from "node:worker_threads";

const { dbPath } = workerData;
appendFileSync(${JSON.stringify(concurrencyLog)}, "+" + dbPath + "\\n");
if (dbPath.includes("worker-timeout")) {
  // Hang until terminated by the client timeout.
  setInterval(() => {}, 60_000);
} else if (dbPath.includes("worker-crash")) {
  appendFileSync(${JSON.stringify(concurrencyLog)}, "-" + dbPath + "\\n");
  process.exit(2);
} else {
  setTimeout(() => {
    appendFileSync(${JSON.stringify(concurrencyLog)}, "-" + dbPath + "\\n");
    parentPort?.postMessage({ ok: true });
  }, 120);
}
`,
  );

  const reports: Array<{ botId: string; error: unknown }> = [];
  const host = await hostFor(profile, createFauxModels(), {
    onReport: (botId, error) => reports.push({ botId, error }),
    sqlitePreflight: {
      workerUrl: pathToFileURL(testWorkerFile),
      timeoutMs: 1_000,
      maxConcurrency: 2,
    },
  });
  try {
    const interrupted = await host.interruptedBots();
    assert.deepEqual(interrupted, [{ botId: "bot:worker-ok", submissionId }]);

    const reportedBotIds = reports.map((r) => r.botId).sort();
    assert.deepEqual(reportedBotIds, ["bot:worker-crash", "bot:worker-timeout"]);
    const timeoutReport = reports.find((r) => r.botId === "bot:worker-timeout");
    assert.match(String(timeoutReport?.error), /timed out/u);
    const crashReport = reports.find((r) => r.botId === "bot:worker-crash");
    assert.match(String(crashReport?.error), /exited unexpectedly/u);

    // Neither timed-out nor crashed workers may quarantine the bot's database.
    for (const id of ["bot:worker-timeout", "bot:worker-crash"]) {
      const dir = path.join(profile, "bots", botDirectoryName(id));
      assert.equal(existsSync(path.join(dir, BOT_SESSION_FILE)), true);
      assert.equal(
        readdirSync(dir).some((name) => name.includes(".corrupt-")),
        false,
      );
    }

    // Verify bounded worker concurrency never exceeded maxConcurrency (2).
    // The timed-out worker never logs its "-" because termination kills it, so
    // its entry remains active in the event replay; a real breach would still
    // push the active set above 2.
    const events = readFileSync(concurrencyLog, "utf8").trim().split("\n");
    assert.equal(
      events.filter((event) => event.startsWith("+")).length,
      5,
      "all 5 unopened bots ran preflight",
    );
    const active = new Set<string>();
    let peak = 0;
    for (const event of events) {
      if (event.startsWith("+")) active.add(event.slice(1));
      else if (event.startsWith("-")) active.delete(event.slice(1));
      peak = Math.max(peak, active.size);
    }
    assert.ok(
      peak <= 2,
      `preflight concurrency peaked at ${peak}, above the configured 2-slot bound`,
    );
  } finally {
    await host.shutdown();
  }
});

test("interruptedBots preflight fan-out honors the default 4-worker concurrency bound", async () => {
  const profile = tempProfile();
  for (let index = 0; index < 8; index += 1) {
    const dir = path.join(profile, "bots", botDirectoryName(`bot:default-pool-${index}`));
    mkdirSync(dir, { recursive: true });
    const db = new DatabaseSync(path.join(dir, BOT_SESSION_FILE));
    db.close();
  }
  const concurrencyLog = path.join(profile, "default-pool.log");
  const workerFile = path.join(profile, "default-pool-worker.mjs");
  writeFileSync(
    workerFile,
    `
import { appendFileSync } from "node:fs";
import { parentPort, workerData } from "node:worker_threads";
const { dbPath } = workerData;
appendFileSync(${JSON.stringify(concurrencyLog)}, "+" + dbPath + "\\n");
setTimeout(() => {
  appendFileSync(${JSON.stringify(concurrencyLog)}, "-" + dbPath + "\\n");
  parentPort?.postMessage({ ok: true });
}, 120);
`,
  );
  const host = await hostFor(profile, createFauxModels(), {
    sqlitePreflight: { workerUrl: pathToFileURL(workerFile), timeoutMs: 5_000 },
  });
  try {
    assert.deepEqual(await host.interruptedBots(), []);
  } finally {
    await host.shutdown();
  }
  const events = readFileSync(concurrencyLog, "utf8").trim().split("\n");
  assert.equal(events.filter((event) => event.startsWith("+")).length, 8);
  const active = new Set<string>();
  let peak = 0;
  for (const event of events) {
    if (event.startsWith("+")) active.add(event.slice(1));
    else if (event.startsWith("-")) active.delete(event.slice(1));
    peak = Math.max(peak, active.size);
  }
  assert.ok(peak <= 4, `default preflight concurrency peaked at ${peak}, above the 4-slot bound`);
  assert.ok(peak >= 2, `expected preflight workers to run concurrently, peak was ${peak}`);
});

test("open falls back to in-process checks when the preflight worker times out, crashes, or is missing", async () => {
  const profile = tempProfile();
  const seedHost = await hostFor(profile, createFauxModels([fauxAssistantMessage("seeded reply")]));
  try {
    const opened = await seedHost.open("bot:preflight-fallback");
    await opened.conversation.configure({ model: FAUX_MODEL_REF }, ctx);
    const settled = await (
      await opened.conversation.submit({ type: "input", content: "before worker failure" }, ctx)
    ).wait(ctx);
    assert.equal(settled.status, "done");
  } finally {
    await seedHost.shutdown();
  }

  const workerDir = path.join(profile, "preflight-workers");
  mkdirSync(workerDir, { recursive: true });
  const timeoutWorker = path.join(workerDir, "timeout.mjs");
  writeFileSync(timeoutWorker, "setInterval(() => {}, 60_000);\n");
  const crashWorker = path.join(workerDir, "crash.mjs");
  writeFileSync(crashWorker, "process.exit(2);\n");
  const cases = [
    { label: "timed-out", workerUrl: pathToFileURL(timeoutWorker), pattern: /timed out/u },
    { label: "crashed", workerUrl: pathToFileURL(crashWorker), pattern: /exited unexpectedly/u },
    {
      label: "missing",
      workerUrl: pathToFileURL(path.join(workerDir, "missing-worker.mjs")),
      pattern: /Cannot find module|ERR_MODULE_NOT_FOUND|missing-worker/u,
    },
  ];
  for (const testCase of cases) {
    const reports: unknown[] = [];
    const host = await hostFor(profile, createFauxModels(), {
      onReport: (_botId, error) => reports.push(error),
      sqlitePreflight: { workerUrl: testCase.workerUrl, timeoutMs: 150 },
    });
    try {
      const reopened = await host.open("bot:preflight-fallback");
      const view = await reopened.conversation.context(ctx);
      assert.ok(
        view.entries.some((entry) => entry.kind === "pi.user"),
        `${testCase.label} preflight worker still opens the healthy Bot with its history`,
      );
      assert.ok(
        reports.some((error) => testCase.pattern.test(String(error))),
        `${testCase.label} preflight worker reports a warning`,
      );
    } finally {
      await host.shutdown();
    }
  }
});

test("a timed-out preflight still recovers a corrupt session through the in-process open", async () => {
  const profile = tempProfile();
  const corruptDir = path.join(profile, "bots", botDirectoryName("bot:fallback-corrupt"));
  const corruptFile = path.join(corruptDir, BOT_SESSION_FILE);
  mkdirSync(corruptDir, { recursive: true });
  writeFileSync(corruptFile, "this is not a sqlite database file\n");

  const timeoutWorker = path.join(profile, "timeout-fallback.mjs");
  writeFileSync(timeoutWorker, "setInterval(() => {}, 60_000);\n");
  const reports: unknown[] = [];
  const host = await hostFor(profile, createFauxModels(), {
    now: () => 1_700_000_000_456,
    onReport: (_botId, error) => reports.push(error),
    sqlitePreflight: { workerUrl: pathToFileURL(timeoutWorker), timeoutMs: 100 },
  });
  try {
    const opened = await host.open("bot:fallback-corrupt");
    assert.equal(
      opened.recoveredCorruptFile,
      `${BOT_SESSION_FILE}.corrupt-1700000000456`,
      "the in-process open still recovers a corrupt database",
    );
    assert.equal(existsSync(corruptFile), true, "a fresh database reopens after quarantine");
  } finally {
    await host.shutdown();
  }
  assert.ok(
    reports.some((error) => /timed out/u.test(String(error))),
    "the preflight timeout warning was reported",
  );
});

test("a preflight timeout releases its concurrency slot even when the worker cannot be terminated", async () => {
  const profile = tempProfile();
  const workerFile = path.join(profile, "wedged-worker.mjs");
  writeFileSync(
    workerFile,
    `
import { spawnSync } from "node:child_process";
import { parentPort, workerData } from "node:worker_threads";
const { dbPath } = workerData;
if (dbPath.includes("wedged")) {
  // Synchronous native wait: worker.terminate() cannot preempt it.
  spawnSync(process.execPath, ["-e", "setTimeout(() => {}, 3000)"]);
}
parentPort?.postMessage({ ok: true });
`,
  );
  const started = Date.now();
  const results = await Promise.all(
    Array.from({ length: 4 }, () =>
      runSqlitePreflightCheck(path.join(profile, "wedged.sqlite"), {
        workerUrl: pathToFileURL(workerFile),
        timeoutMs: 150,
      }),
    ),
  );
  const elapsed = Date.now() - started;
  assert.ok(
    elapsed < 1_500,
    `wedged workers held the 4-slot pool for ${elapsed} ms instead of releasing at the deadline`,
  );
  for (const result of results) {
    assert.equal(result.ok, false);
    assert.equal(result.kind, "error");
    assert.match(String(result.error), /timed out/u);
  }
  const healthy = await runSqlitePreflightCheck(path.join(profile, "healthy.sqlite"), {
    workerUrl: pathToFileURL(workerFile),
    timeoutMs: 1_000,
  });
  assert.deepEqual(
    healthy,
    { ok: true },
    "a healthy check can acquire the pool after wedged timeouts",
  );
});

test("openRoutine isolates each routine's SQLite database, closes idle routines, and cleans up on destroy", async () => {
  const profile = tempProfile();
  const host = await hostFor(profile, createFauxModels(), { idleCloseMs: 1_000 });
  try {
    const main = await host.open("bot:iso");
    const [r1, r2] = await Promise.all([
      host.openRoutine("bot:iso", "routine-1"),
      host.openRoutine("bot:iso", "routine-2"),
    ]);

    const mainDb = path.join(profile, "bots", botDirectoryName("bot:iso"), BOT_SESSION_FILE);
    const r1Db = path.join(
      profile,
      "bots",
      botDirectoryName("bot:iso"),
      BOT_ROUTINES_DIR,
      routineDirectoryName("routine-1"),
      BOT_SESSION_FILE,
    );
    const r2Db = path.join(
      profile,
      "bots",
      botDirectoryName("bot:iso"),
      BOT_ROUTINES_DIR,
      routineDirectoryName("routine-2"),
      BOT_SESSION_FILE,
    );
    assert.equal(existsSync(mainDb), true);
    assert.equal(existsSync(r1Db), true);
    assert.equal(existsSync(r2Db), true);
    assert.notEqual(main.conversation, r1.conversation);
    assert.notEqual(r1.conversation, r2.conversation);
    assert.deepEqual(host.openRoutineIds("bot:iso").sort(), ["routine-1", "routine-2"]);

    // Idle timeout closes routine harnesses automatically.
    await waitFor(
      () =>
        !host.isRoutineOpen("bot:iso", "routine-1") && !host.isRoutineOpen("bot:iso", "routine-2"),
      { what: "idle routine harnesses to close" },
    );

    // destroyRoutine removes only that routine's directory.
    await host.destroyRoutine("bot:iso", "routine-1");
    assert.equal(existsSync(r1Db), false);
    assert.equal(existsSync(r2Db), true);
    assert.equal(existsSync(mainDb), true);

    // destroy(botId) removes main and all remaining nested routine DBs.
    await host.destroy("bot:iso");
    assert.equal(existsSync(mainDb), false);
    assert.equal(existsSync(r2Db), false);
  } finally {
    await host.shutdown();
  }
});
