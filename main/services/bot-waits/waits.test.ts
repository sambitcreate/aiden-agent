import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { BOT_WAITS_MAX_PER_BOT, createBotWaitStore, renderActiveBotWaits } from "./store.js";
import { botAwaitEventCandidate } from "./tool.js";

test("bot wait store persists, filters by routineId, expires stale waits, and enforces cap", async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "aiden-bot-waits-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  let clock = 1_000_000;
  let seq = 0;
  const store = createBotWaitStore({
    profileDir: () => dir,
    now: () => clock,
    newId: () => `w-${++seq}`,
  });

  const w1 = await store.open("bot-1", {
    note: "Check whether PR #42 merged",
    routineId: "r-morning",
    ttlHours: 2,
  });
  const w2 = await store.open("bot-1", {
    note: "Follow up on flight refund",
    ttlHours: 24,
  });

  const morning = await store.matchingForRoutine("bot-1", "r-morning");
  assert.deepEqual(
    morning.map((w) => w.id),
    [w1.id, w2.id],
  );
  const other = await store.matchingForRoutine("bot-1", "r-other");
  assert.deepEqual(
    other.map((w) => w.id),
    [w2.id],
    "routine-bound wait does not wake unrelated routine",
  );
  const rendered = renderActiveBotWaits(morning);
  assert.match(rendered, /<open_waits>/u);
  assert.match(rendered, /PR #42 merged/u);

  // Expire w1 after 3 hours.
  clock += 3 * 60 * 60 * 1_000;
  const afterExpiry = await store.list("bot-1");
  assert.deepEqual(
    afterExpiry.map((w) => w.id),
    [w2.id],
  );

  // Close w2.
  assert.equal(await store.close("bot-1", w2.id), true);
  assert.deepEqual(await store.list("bot-1"), []);

  // Cap check.
  for (let i = 0; i < BOT_WAITS_MAX_PER_BOT; i++) {
    await store.open("bot-1", { note: `Wait ${i}` });
  }
  await assert.rejects(() => store.open("bot-1", { note: "Overflow" }), /At most/u);
});

test("await_event tool allows open only on clean person turns, while close and list work on routine turns", async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "aiden-bot-waits-tool-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const store = createBotWaitStore({ profileDir: () => dir });
  let owner = true;
  let tainted = false;
  const candidate = botAwaitEventCandidate("bot-1", {
    store,
    ownerStarted: async () => owner,
    readOutside: async () => tainted,
  });
  const bound = candidate.bind!({
    callId: "c1",
    signal: new AbortController().signal,
    entries: async () => [],
    submissions: async () => [],
    appendEntry: async () => {},
    memo: async (_name, value) => value,
  });

  const parse = (res: Awaited<ReturnType<typeof bound.execute>>) => {
    const first = res.content[0];
    assert.ok(first && first.type === "text");
    return JSON.parse(first.text) as Record<string, unknown>;
  };

  const opened = parse(
    await bound.execute(
      "c1",
      { action: "open", note: "Wait for CI green", routineId: "r1" },
      undefined,
    ),
  );
  assert.equal(opened.ok, true);
  const waitId = (opened.wait as { id: string }).id;

  // Routine turn (owner = false) cannot open a new wait, but can list and close!
  owner = false;
  const deniedOpen = parse(await bound.execute("c2", { action: "open", note: "Loop" }, undefined));
  assert.equal(deniedOpen.ok, false);
  assert.equal(deniedOpen.code, "not_person_turn");

  const listed = parse(await bound.execute("c3", { action: "list" }, undefined));
  assert.equal((listed.waits as unknown[]).length, 1);

  const closed = parse(await bound.execute("c4", { action: "close", waitId }, undefined));
  assert.equal(closed.ok, true);

  // Tainted person turn cannot open a wait.
  owner = true;
  tainted = true;
  const deniedTainted = parse(
    await bound.execute("c5", { action: "open", note: "Injected" }, undefined),
  );
  assert.equal(deniedTainted.ok, false);
  assert.equal(deniedTainted.code, "outside_content_tainted");
});

test("bot wait store clears routine-bound waits on routine deletion and tombstones forgotten Bots", async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "aiden-bot-waits-cleanup-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const store = createBotWaitStore({ profileDir: () => dir });
  await store.open("bot-1", { note: "Bound wait", routineId: "r-1" });
  await store.open("bot-1", { note: "General wait" });
  await store.clearForRoutine("bot-1", "r-1");
  const remaining = await store.list("bot-1");
  assert.equal(remaining.length, 1);
  assert.equal(remaining[0]?.note, "General wait");
  await store.forgetBot("bot-1");
  assert.deepEqual(await store.list("bot-1"), []);
  await assert.rejects(() => store.open("bot-1", { note: "After delete" }), /no longer available/u);
});
