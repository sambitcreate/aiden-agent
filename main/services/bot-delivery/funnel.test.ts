import { DEFAULT_BOT_INTERRUPTIONS } from "../../../renderer/shared/bots.js";
import { countedToday, createBotDeliveryGate } from "./gate.js";
import assert from "node:assert/strict";
import { mkdir, mkdtemp, rename, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  ALWAYS_NOW_GATE,
  createBotDeliveryFunnel,
  type BotDeliveryGate,
  type BotDeliveryInput,
} from "./funnel.js";
import {
  BOT_DELIVERIES_DUE_MAX,
  BOT_DELIVERIES_FILE,
  BotDeliveryHistoryFullError,
  createBotDeliveryLog,
  type BotDeliveryRow,
} from "./log.js";
import { botSessionDirectory } from "../bot-routine-notes.js";
import type { ScheduledTask } from "../types.js";
import { createBotNotificationFeed } from "../bot-routine-notifications.js";
import { temporaryDirectory } from "../../shared/temp-dir-test-support.js";

const NOW = Date.parse("2026-10-27T09:00:00.000Z");
const HOUR = 60 * 60 * 1_000;

function task(overrides: Partial<ScheduledTask> = {}): ScheduledTask {
  return {
    id: "routine-1",
    name: "Morning brief",
    enabled: true,
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    permission: "read-only",
    botId: "bot:scout",
    routineSchedule: { kind: "daily", time: "09:00" },
    notify: true,
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  };
}

function routineResult(overrides: Partial<BotDeliveryInput> = {}): BotDeliveryInput {
  return {
    botId: "bot:scout",
    class: "routine_result",
    dedupeKey: "routine:routine-1:1761555600000",
    title: "Morning brief",
    body: "Your first meeting is at 9:30 with Priya.",
    status: "succeeded",
    routineTask: task(),
    requestId: "routine:routine-1:1761555600000",
    ...overrides,
  };
}

async function harness(
  gate: BotDeliveryGate = ALWAYS_NOW_GATE,
  ports: {
    mac?(input: BotDeliveryInput): Promise<void>;
    ownsPeerFinal?(botId: string, requestId: string): Promise<boolean>;
    inFront?(botId: string): boolean;
  } = {},
) {
  const profile = await mkdtemp(path.join(os.tmpdir(), "aiden-bot-delivery-"));
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const calls = { mac: [] as BotDeliveryInput[] };
  const funnel = createBotDeliveryFunnel({
    log,
    gate,
    ownsPeerFinal: ports.ownsPeerFinal,
    ...(ports.inFront ? { inFront: ports.inFront } : {}),
    mac: async (input) => {
      calls.mac.push(input);
      await ports.mac?.(input);
    },
    now: () => NOW,
  });
  return {
    profile,
    log,
    funnel,
    calls,
    cleanup: () => rm(profile, { recursive: true, force: true }),
  };
}

test("sends a routine result to mac and the phone feed once", async (t) => {
  const h = await harness();
  t.after(h.cleanup);
  const input = routineResult();

  assert.equal(await h.funnel.deliver(input), "sent");
  assert.equal(await h.funnel.deliver(input), "duplicate");

  assert.equal(h.calls.mac.length, 1, "one Mac banner");

  const rows = await h.log.due(undefined, NOW);
  assert.equal(rows.length, 1);
  assert.deepEqual(
    { ...rows[0], id: undefined },
    {
      id: undefined,
      botId: "bot:scout",
      class: "routine_result",
      dedupeKey: input.dedupeKey,
      title: "Morning brief",
      body: input.body,
      routineId: "routine-1",
      requestId: input.requestId,
      status: "succeeded",
      createdAt: NOW,
      deliverAfter: NOW,
      sentAt: NOW,
    },
  );
  assert.ok(rows[0]!.id.length > 0);
});

test("a message for a Bot whose chat is in front on desktop skips the Mac banner without silencing paired phones", async (t) => {
  let gateAsked = 0;
  const h = await harness(
    {
      decide: async () => {
        gateAsked += 1;
        return { kind: "now" };
      },
    },
    { inFront: (botId) => botId === "bot:scout" },
  );
  t.after(h.cleanup);
  const phones = createBotNotificationFeed({
    log: h.log,
    botName: async () => "Scout",
    now: () => NOW + 1,
  });
  const issue: BotDeliveryInput = {
    botId: "bot:scout",
    class: "issue",
    dedupeKey: "issue:i1",
    title: "Morning brief needs you",
    body: "Sign in again.",
    status: "info",
  };

  assert.equal(await h.funnel.deliver(issue), "suppressed");
  assert.equal(await h.funnel.deliver(routineResult()), "suppressed");
  assert.equal(h.calls.mac.length, 0, "no redundant desktop banner");
  assert.deepEqual(
    (await phones.list(undefined, { issues: true })).notifications.map((n) => n.botId),
    ["bot:scout", "bot:scout"],
    "paired phones still receive the feed entries",
  );
  assert.equal(gateAsked, 0, "nothing was held for quiet hours or spent from the daily limit");
  assert.equal(countedToday(await h.log.list("bot:scout"), NOW - HOUR, NOW), 0);
  assert.equal((await h.log.list("bot:scout")).length, 2, "both stay in the record");

  // Another Bot, whose chat is not the one in front, still sends its desktop banner.
  assert.equal(await h.funnel.deliver({ ...issue, botId: "bot:ada" }), "sent");
  assert.equal(h.calls.mac.length, 1);
  assert.deepEqual(
    (await phones.list(undefined, { issues: true })).notifications.map((n) => n.botId).sort(),
    ["bot:ada", "bot:scout", "bot:scout"],
  );
});

test("a chat probe that fails counts as not in front, so the person is still told", async (t) => {
  const h = await harness(ALWAYS_NOW_GATE, {
    inFront: () => {
      throw new Error("the window went away");
    },
  });
  t.after(h.cleanup);
  assert.equal(await h.funnel.deliver(routineResult()), "sent");
  assert.equal(h.calls.mac.length, 1);
});

test("a deferred row is invisible to phones until it is due", async (t) => {
  const h = await harness({ decide: async () => ({ kind: "defer", until: NOW + HOUR }) });
  t.after(h.cleanup);

  assert.equal(await h.funnel.deliver(routineResult()), "deferred");
  assert.equal(await h.funnel.deliver(routineResult()), "deferred", "a held row stays held");
  assert.deepEqual(await h.log.due(undefined, NOW), []);
  assert.deepEqual(
    await h.log.due(undefined, NOW + HOUR),
    [],
    "release waits for the current quiet-hours check",
  );
  assert.equal(h.calls.mac.length, 0);
  await h.funnel.flush(NOW + HOUR);
  assert.deepEqual(
    (await h.log.due(undefined, NOW + HOUR)).map(({ title }) => title),
    ["Morning brief"],
  );
});

test("suppressed rows are logged but never notified", async (t) => {
  const h = await harness({ decide: async () => ({ kind: "suppress", reason: "daily_limit" }) });
  t.after(h.cleanup);
  const input = routineResult();

  assert.equal(await h.funnel.deliver(input), "suppressed");
  const row = await h.log.find(input.botId, input.dedupeKey);
  assert.equal(row?.suppressed, true, "the row is kept for the record");
  assert.deepEqual(await h.log.due(undefined, NOW), [], "phones never hear it");
  assert.deepEqual(await h.log.due(undefined, NOW + 24 * HOUR), [], "it never becomes due");
  assert.equal(h.calls.mac.length, 0);
});

test("forgetBot removes the Bot's rows", async (t) => {
  const h = await harness();
  t.after(h.cleanup);
  await h.funnel.deliver(routineResult());
  await h.funnel.deliver(
    routineResult({ botId: "bot:chef", dedupeKey: "routine:routine-2:1", title: "Dinner" }),
  );

  await h.log.forgetBot("bot:scout");

  assert.deepEqual(
    (await h.log.due(undefined, NOW)).map(({ botId, title }) => ({ botId, title })),
    [{ botId: "bot:chef", title: "Dinner" }],
  );
});

test("one message is deduped per Bot, not across Bots", async (t) => {
  const h = await harness();
  t.after(h.cleanup);

  assert.equal(await h.funnel.deliver(routineResult()), "sent");
  assert.equal(await h.funnel.deliver(routineResult({ botId: "bot:chef" })), "sent");
  assert.equal((await h.log.due(undefined, NOW)).length, 2);
});

test("a failed send stays owed until a retry goes out", async (t) => {
  let attempts = 0;
  const h = await harness(ALWAYS_NOW_GATE, {
    mac: async () => {
      attempts += 1;
      if (attempts === 1) throw new Error("The banner is unavailable.");
    },
  });
  t.after(h.cleanup);
  const input = routineResult();

  await assert.rejects(h.funnel.deliver(input), /banner is unavailable/u);
  assert.equal((await h.log.find(input.botId, input.dedupeKey))?.sentAt, undefined, "not yet sent");

  assert.equal(await h.funnel.deliver(input), "sent");
  assert.equal((await h.log.find(input.botId, input.dedupeKey))?.sentAt, NOW);
  assert.equal((await h.log.due(undefined, NOW)).length, 1, "the retry reused the row");

  assert.equal(await h.funnel.deliver(input), "duplicate");
  assert.equal(h.calls.mac.length, 2);
});

test("rows from a release with separate channel stamps load and are never sent again", async (t) => {
  const h = await harness();
  t.after(h.cleanup);
  const stored = (
    dedupeKey: string,
    stamps: Record<string, unknown>,
  ): Omit<BotDeliveryRow, "id"> => ({
    botId: "bot:scout",
    class: "digest",
    dedupeKey,
    title: "Scout",
    body: "Updates",
    status: "info",
    createdAt: NOW,
    deliverAfter: NOW + HOUR,
    ...stamps,
  });
  // The banner went out; the retired channel never took the message.
  await h.log.append(stored("banner-only", { macSentAt: NOW }));
  await h.log.append(stored("both", { macSentAt: NOW, telegramSentAt: NOW, sentAt: NOW }));
  await h.log.append(stored("bad-stamp", { macSentAt: NOW, telegramSentAt: "x", sentAt: NOW }));

  await h.funnel.flush(NOW + 2 * HOUR);
  assert.equal(
    await h.funnel.deliver({
      ...stored("banner-only", {}),
      class: "digest",
    }),
    "duplicate",
  );

  assert.equal(h.calls.mac.length, 0);
  const rows = await h.log.list("bot:scout");
  assert.equal(rows.length, 3);
  assert.ok(rows.every((row) => row.sentAt === NOW));
});

test("a gate that counts calls is asked once across a delivery and its retry", async (t) => {
  let gateCalls = 0;
  let holdNewMessages = false;
  const gate: BotDeliveryGate = {
    decide: async () => {
      gateCalls += 1;
      return holdNewMessages ? { kind: "defer", until: NOW + HOUR } : { kind: "now" };
    },
  };
  let attempts = 0;
  const h = await harness(gate, {
    mac: async () => {
      attempts += 1;
      if (attempts === 1) throw new Error("The banner is unavailable.");
    },
  });
  t.after(h.cleanup);
  const input = routineResult();

  await assert.rejects(h.funnel.deliver(input), /banner is unavailable/u);
  // A cap arriving between the two attempts would hold a new message, but the
  // stored row already passed the gate and must still be finished.
  holdNewMessages = true;

  assert.equal(await h.funnel.deliver(input), "sent");
  assert.equal(gateCalls, 1, "the gate saw the delivery, not its retry");
  assert.equal(h.calls.mac.length, 2);

  assert.equal(await h.funnel.deliver(input), "duplicate");
  assert.equal(gateCalls, 1, "a duplicate never reaches the gate");
});

test("three held rows produce one digest banner and stay three rows for phones", async (t) => {
  const h = await harness({ decide: async () => ({ kind: "defer", until: NOW + HOUR }) });
  t.after(h.cleanup);
  for (const key of ["a", "b", "c"]) {
    assert.equal(
      await h.funnel.deliver(routineResult({ dedupeKey: key, requestId: key })),
      "deferred",
    );
  }
  assert.equal(await h.funnel.flush(NOW), NOW + HOUR, "nothing is due yet; the next held row is");
  assert.equal(h.calls.mac.length, 0);
  assert.equal(await h.funnel.flush(NOW + HOUR), undefined);
  assert.equal(h.calls.mac.length, 1);
  assert.equal(h.calls.mac[0]?.class, "digest");
  assert.equal(h.calls.mac[0]?.body, "While you were away: 3 updates.");
  assert.equal(
    (await h.log.due(undefined, NOW + HOUR)).filter((row) => row.class === "routine_result").length,
    3,
  );
  assert.ok((await h.log.list("bot:scout")).every((row) => row.sentAt !== undefined));
  await h.funnel.flush(NOW + 2 * HOUR);
  assert.equal(h.calls.mac.length, 1, "a flushed row is never sent again");
});

test("an away digest that keeps failing to send stays one digest and goes out once", async (t) => {
  let bannerUp = false;
  const h = await harness(
    { decide: async () => ({ kind: "defer", until: NOW + HOUR }) },
    {
      mac: async () => {
        if (!bannerUp) throw new Error("The banner is unavailable.");
      },
    },
  );
  t.after(h.cleanup);
  for (const key of ["a", "b"])
    await h.funnel.deliver(routineResult({ dedupeKey: key, requestId: key }));
  await h.funnel.flush(NOW + HOUR);
  await h.funnel.flush(NOW + HOUR + 5 * 60_000);
  await h.funnel.flush(NOW + HOUR + 10 * 60_000);
  bannerUp = true;
  await h.funnel.flush(NOW + HOUR + 15 * 60_000);
  await h.funnel.flush(NOW + HOUR + 20 * 60_000);
  const keys = new Set(h.calls.mac.map((input) => input.dedupeKey));
  assert.equal(keys.size, 1, "every attempt is the same digest");
  assert.equal(h.calls.mac.length, 4, "three failures, then one success, then nothing");
  assert.equal(
    (await h.log.due(undefined, NOW + 2 * HOUR)).filter((row) => row.class === "routine_result")
      .length,
    2,
  );
});

test("a held issue is sent on its own, from the stored row", async (t) => {
  const h = await harness({ decide: async () => ({ kind: "defer", until: NOW + HOUR }) });
  t.after(h.cleanup);
  await h.funnel.deliver({
    botId: "bot:scout",
    class: "issue",
    dedupeKey: "issue:1",
    title: "Briefing needs you",
    body: "Sign in again.",
    status: "info",
  });
  await h.funnel.deliver(routineResult());
  await h.funnel.flush(NOW + HOUR);
  assert.deepEqual(
    h.calls.mac.map((input) => [input.class, input.title]),
    [
      ["issue", "Briefing needs you"],
      ["routine_result", "Morning brief"],
    ],
  );
});

test("the first row over the daily limit leaves one note that more is in the chat", async (t) => {
  const h = await harness({
    decide: async () => ({
      kind: "suppress",
      reason: "daily_limit",
      digestKey: "digest:limit:2026-10-27",
    }),
  });
  t.after(h.cleanup);
  assert.equal(await h.funnel.deliver(routineResult({ dedupeKey: "a" })), "suppressed");
  assert.equal(await h.funnel.deliver(routineResult({ dedupeKey: "b" })), "suppressed");
  assert.deepEqual(
    h.calls.mac.map((input) => input.body),
    ["More updates are in the chat."],
  );
  assert.deepEqual(
    (await h.log.due(undefined, NOW)).map((row) => row.class),
    ["digest"],
  );
});

test("two deliveries of one key at once send once", async (t) => {
  const h = await harness();
  t.after(h.cleanup);
  const [first, second] = await Promise.all([
    h.funnel.deliver(routineResult()),
    h.funnel.deliver(routineResult()),
  ]);
  assert.deepEqual([first, second].sort(), ["duplicate", "sent"]);
  assert.equal(h.calls.mac.length, 1);
});

test("a delivery after the Bot is forgotten writes nothing and sends nothing", async (t) => {
  const h = await harness();
  t.after(h.cleanup);
  await h.log.forgetBot("bot:scout");
  assert.equal(await h.funnel.deliver(routineResult()), "duplicate");
  assert.equal(h.calls.mac.length, 0);
  assert.deepEqual(await h.log.list("bot:scout"), []);
});

test("a slept-through morning does not release held results on the following quiet night", async (t) => {
  let now = Date.parse("2026-10-27T23:00:00Z");
  const profile = await temporaryDirectory(t, "aiden-delivery-sleep-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => now });
  const gate = createBotDeliveryGate({
    settings: async () => DEFAULT_BOT_INTERRUPTIONS,
    sentToday: async () => 0,
    timeZone: () => "UTC",
  });
  const sends: string[] = [];
  const open = () =>
    createBotDeliveryFunnel({
      log,
      gate,
      now: () => now,
      mac: async () => {
        sends.push("mac");
      },
    });
  const input = routineResult();
  assert.equal(await open().deliver(input), "deferred");
  now += 24 * HOUR;
  const nextMorning = Date.parse("2026-10-29T07:00:00Z");
  const restarted = open();
  assert.deepEqual(
    await log.due(undefined, now),
    [],
    "a phone polling before the first flush stays quiet",
  );
  assert.equal(
    await restarted.deliver(input),
    "deferred",
    "a retried delivery also respects the new night",
  );
  assert.equal(await restarted.flush(now), nextMorning);
  assert.deepEqual(sends, []);
  const phoneCursor = now;
  now = nextMorning;
  await restarted.flush(now);
  assert.deepEqual(sends, ["mac"]);
  assert.deepEqual(
    (await log.due(phoneCursor, now)).map((row) => row.dedupeKey),
    [input.dedupeKey],
  );
});

test("several results competing for the last daily slot produce one result and one limit note", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-delivery-limit-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const gate = createBotDeliveryGate({
    settings: async () => ({ ...DEFAULT_BOT_INTERRUPTIONS, dailyLimit: 1 }),
    sentToday: async (botId, start, at) => countedToday(await log.list(botId), start, at),
    timeZone: () => "UTC",
  });
  const banners: string[] = [];
  const funnel = createBotDeliveryFunnel({
    log,
    gate,
    now: () => NOW,
    mac: async (input) => {
      banners.push(input.class);
    },
  });
  const results = await Promise.all(
    ["a", "b", "c"].map((key) => funnel.deliver(routineResult({ dedupeKey: key }))),
  );
  assert.deepEqual(results.sort(), ["sent", "suppressed", "suppressed"]);
  assert.deepEqual(banners, ["routine_result", "digest"]);
});

test("an overdue group released on a full-budget day still sends its issue", async (t) => {
  let now = Date.parse("2026-10-27T23:00:00Z");
  const profile = await temporaryDirectory(t, "aiden-delivery-held-budget-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => now });
  const gate = createBotDeliveryGate({
    settings: async () => ({ ...DEFAULT_BOT_INTERRUPTIONS, dailyLimit: 1 }),
    sentToday: async (id, start, at) => countedToday(await log.list(id), start, at),
    timeZone: () => "UTC",
  });
  const banners: string[] = [];
  const funnel = createBotDeliveryFunnel({
    log,
    gate,
    now: () => now,
    mac: async (input) => {
      banners.push(input.class);
    },
  });
  await funnel.deliver(routineResult({ dedupeKey: "held" }));
  await funnel.deliver({ ...routineResult({ dedupeKey: "issue" }), class: "issue" });
  now += 10 * HOUR;
  await funnel.deliver(routineResult({ dedupeKey: "first" }));
  await funnel.flush(now);
  assert.deepEqual(banners, ["routine_result", "digest", "issue"]);
  assert.equal((await log.find("bot:scout", "held"))?.suppressed, true);
  assert.ok(!(await log.due(undefined, now)).some((row) => row.dedupeKey === "held"));
});

test("delegation suppresses the initial routine update and delivers one counted root final; quiet roots send no channels", async (t) => {
  const h = await harness(ALWAYS_NOW_GATE, {
    ownsPeerFinal: async (_bot, request) => request === "routine:routine-1:1761555600000",
  });
  t.after(h.cleanup);
  assert.equal(await h.funnel.deliver(routineResult()), "suppressed");
  assert.equal((await h.log.list("bot:scout")).length, 0);
  const final = {
    ...routineResult(),
    class: "peer_result" as const,
    dedupeKey: "peer-root:accepted-root",
    routineTask: undefined,
    requestId: "accepted-root",
  };
  assert.equal(await h.funnel.deliver(final), "sent");
  assert.equal(await h.funnel.deliver(final), "duplicate");
  assert.equal(h.calls.mac.length, 1);
  assert.equal((await h.log.list("bot:scout"))[0]?.class, "peer_result");
  assert.equal(
    await h.funnel.deliver({ ...final, dedupeKey: "peer-root:quiet-root", quiet: true }),
    "suppressed",
  );
  assert.equal(h.calls.mac.length, 1);
  const rows = await h.log.list("bot:scout");
  assert.equal(rows.find((row) => row.dedupeKey === "peer-root:quiet-root")?.quiet, true);
});

test("a quiet peer final cannot create a daily-limit digest or enter a later mixed digest", async (t) => {
  let decisions = 0;
  const h = await harness({
    decide: async () => {
      decisions++;
      return { kind: "suppress", reason: "daily_limit", digestKey: "daily-limit" };
    },
  });
  t.after(h.cleanup);
  await h.funnel.deliver({
    ...routineResult(),
    class: "peer_result",
    dedupeKey: "peer-quiet",
    requestId: "root-quiet",
    quiet: true,
  });
  await h.funnel.flush(NOW + HOUR);
  assert.equal(decisions, 0);
  assert.equal(h.calls.mac.length, 0);
  const rows = await h.log.list("bot:scout");
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.quiet, true);
  assert.equal(rows[0]?.class, "peer_result");
});

test("a peer final awaiting the delivery gate cannot write or notify a replacement Bot", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-delivery-identity-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const log = createBotDeliveryLog({ profileDir: () => root }),
    channels: string[] = [];
  let current = "old",
    replace = true;
  const publication = {
      assertCurrent: async () => {
        if (current !== "old") throw new Error("Previous Bot identity");
      },
    },
    funnel = createBotDeliveryFunnel({
      log,
      gate: {
        decide: async () => {
          if (replace) current = "replacement";
          return { kind: "now" };
        },
      },
      now: () => NOW,
      mac: async () => {
        channels.push("mac");
      },
    }),
    input = {
      botId: "bot:scout",
      class: "peer_result" as const,
      dedupeKey: "old-peer-root",
      title: "Private final",
      body: "Old private result",
      status: "succeeded" as const,
      publication,
    };
  await assert.rejects(funnel.deliver(input), /Previous Bot identity/u);
  assert.deepEqual(await log.list(input.botId), []);
  assert.deepEqual(channels, []);
  current = "old";
  replace = false;
  assert.equal(await funnel.deliver(input), "sent");
  assert.equal((await log.list(input.botId)).length, 1);
  assert.deepEqual(channels, ["mac"]);
});

test("quiet-hours peer results revalidate their protected original root after reopening and cannot join a replacement digest", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-delayed-identity-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const log = createBotDeliveryLog({ profileDir: () => root }),
    channels: string[] = [];
  let live = true;
  const peerPublication = async () =>
      live
        ? {
            assertCurrent: async () => {
              if (!live) throw new Error("retired root");
            },
          }
        : undefined,
    ports = {
      log,
      peerPublication,
      gate: { decide: async () => ({ kind: "defer" as const, until: NOW + HOUR }) },
      now: () => NOW,
      mac: async () => {
        channels.push("mac");
      },
    },
    funnel = createBotDeliveryFunnel(ports);
  for (const requestId of ["first-root", "second-root"])
    assert.equal(
      await funnel.deliver({
        botId: "bot:scout",
        class: "peer_result",
        dedupeKey: requestId,
        requestId,
        title: "Peer result",
        body: "Private old result",
        status: "succeeded",
      }),
      "deferred",
    );
  live = false;
  const reopened = createBotDeliveryFunnel({
    ...ports,
    log: createBotDeliveryLog({ profileDir: () => root }),
  });
  await reopened.flush(NOW + HOUR);
  assert.deepEqual(channels, []);
  assert.equal((await log.list("bot:scout")).length, 2, "no replacement digest is published");
  live = true;
  await reopened.flush(NOW + HOUR);
  assert.deepEqual(channels, ["mac"]);
  assert.equal((await log.list("bot:scout")).filter((row) => row.class === "digest").length, 1);
  await reopened.flush(NOW + HOUR);
  assert.equal(channels.length, 1);
});

test("a peer final held past quiet hours is stopped by a full budget, and its root stays protected until the limit note lands", async (t) => {
  let now = Date.parse("2026-10-27T23:00:00Z");
  const profile = await temporaryDirectory(t, "aiden-peer-held-budget-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => now });
  const gate = createBotDeliveryGate({
    settings: async () => ({ ...DEFAULT_BOT_INTERRUPTIONS, dailyLimit: 1 }),
    sentToday: async (id, start, at) => countedToday(await log.list(id), start, at),
    timeZone: () => "UTC",
  });
  const banners: string[] = [],
    settled: string[] = [];
  let bannerDown = false;
  const funnel = createBotDeliveryFunnel({
    log,
    gate,
    now: () => now,
    peerPublication: async () => ({ assertCurrent: async () => {} }),
    peerSettled: async (_bot, root) => {
      settled.push(root);
    },
    mac: async (input) => {
      if (bannerDown) throw new Error("the banner is down");
      banners.push(input.class);
    },
  });
  const final: BotDeliveryInput = {
    botId: "bot:scout",
    class: "peer_result",
    dedupeKey: "held-final",
    requestId: "held-root",
    title: "Peer result",
    body: "Held result",
    status: "succeeded",
  };
  assert.equal(await funnel.deliver(final), "deferred");
  now += 10 * HOUR;
  await funnel.deliver(routineResult({ dedupeKey: "first" }));
  bannerDown = true;
  await funnel.flush(now);
  assert.deepEqual(banners, ["routine_result"], "the final itself never goes out over the cap");
  assert.equal((await log.find("bot:scout", "held-final"))?.suppressed, true);
  assert.ok(!(await log.due(undefined, now)).some((row) => row.dedupeKey === "held-final"));
  const note = (await log.list("bot:scout")).find((row) => row.class === "digest");
  assert.deepEqual(note?.peerRootIds, ["held-root"]);
  await funnel.flush(now);
  assert.deepEqual(settled, [], "the root waits for the owed note");
  bannerDown = false;
  await funnel.flush(now);
  assert.deepEqual(settled, ["held-root"]);
  assert.deepEqual(banners, ["routine_result", "digest"]);
});

for (const [path_, second] of [
  ["held past quiet hours", "defer"],
  ["stopped at admission", "suppress"],
] as const) {
  test(`a later final ${path_} stays protected until the day's shared limit note lands`, async (t) => {
    const profile = await temporaryDirectory(t, "aiden-peer-shared-note-");
    const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
    const limit = {
      kind: "suppress",
      reason: "daily_limit",
      digestKey: "digest:limit:today",
    } as const;
    const settled: string[] = [];
    let bannerDown = true;
    const funnel = createBotDeliveryFunnel({
      log,
      now: () => NOW,
      gate: {
        decide: async (input) =>
          input.dedupeKey === "first" || second === "defer"
            ? { kind: "defer", until: NOW + (input.dedupeKey === "first" ? HOUR : 2 * HOUR) }
            : limit,
        quietUntil: async () => undefined,
        reviewHeld: async () => limit,
      },
      peerPublication: async () => ({ assertCurrent: async () => {} }),
      peerSettled: async (_bot, root) => {
        settled.push(root);
      },
      mac: async () => {
        if (bannerDown) throw new Error("the banner is down");
      },
    });
    const final = (key: string, root: string): BotDeliveryInput => ({
      botId: "bot:scout",
      class: "peer_result",
      dedupeKey: key,
      requestId: root,
      title: "Peer result",
      body: "Held result",
      status: "succeeded",
    });
    await funnel.deliver(final("first", "first-root"));
    await funnel.flush(NOW + HOUR);
    await funnel.deliver(final("second", "second-root"));
    await funnel.flush(NOW + 2 * HOUR);
    assert.equal((await log.find("bot:scout", "second"))?.suppressed, true);
    await funnel.flush(NOW + 2 * HOUR);
    assert.deepEqual(settled, [], "the shared note is still owed");
    bannerDown = false;
    await funnel.flush(NOW + 2 * HOUR);
    assert.deepEqual([...settled].sort(), ["first-root", "second-root"]);
  });
}

test("a final suppressed after the day's limit note went out settles without waiting on it", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-peer-sent-note-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const settled: string[] = [],
    banners: string[] = [];
  const funnel = createBotDeliveryFunnel({
    log,
    now: () => NOW,
    gate: {
      decide: async () => ({
        kind: "suppress",
        reason: "daily_limit",
        digestKey: "digest:limit:today",
      }),
    },
    peerPublication: async () => ({ assertCurrent: async () => {} }),
    peerSettled: async (_bot, root) => {
      settled.push(root);
    },
    mac: async (input) => {
      banners.push(input.class);
    },
  });
  const final = (key: string, root: string): BotDeliveryInput => ({
    botId: "bot:scout",
    class: "peer_result",
    dedupeKey: key,
    requestId: root,
    title: "Peer result",
    body: "Result",
    status: "succeeded",
  });
  await funnel.deliver(final("first", "first-root"));
  await funnel.deliver(final("second", "second-root"));
  await funnel.flush(NOW);
  assert.deepEqual([...new Set(settled)].sort(), ["first-root", "second-root"]);
  assert.deepEqual(banners, ["digest"], "one note for the day, never a second");
  assert.deepEqual((await log.find("bot:scout", "digest:limit:today"))?.peerRootIds, [
    "first-root",
  ]);
});

test("a note refuses a root past what a stored row can hold, and stays readable", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-peer-note-cap-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const roots = Array.from({ length: 200 }, (_, index) => `root-${index}`);
  const { row } = await log.append({
    botId: "bot:scout",
    class: "digest",
    dedupeKey: "digest:limit:today",
    title: "Scout",
    body: "More updates are in the chat.",
    status: "info",
    createdAt: NOW,
    deliverAfter: NOW,
    peerRootIds: roots,
  });
  await log.addPeerRoots("bot:scout", row.id, ["root-0"]);
  await assert.rejects(
    log.addPeerRoots("bot:scout", row.id, ["root-200"]),
    BotDeliveryHistoryFullError,
  );
  const reopened = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  assert.deepEqual((await reopened.find("bot:scout", "digest:limit:today"))?.peerRootIds, roots);
});

for (const [name, review] of [
  ["released", undefined],
  [
    "stopped by the budget",
    { kind: "suppress", reason: "daily_limit", digestKey: "digest:limit:today" },
  ],
] as const) {
  test(`a peer root retired during the flush's gate review cannot publish a held row ${name}`, async (t) => {
    const profile = await temporaryDirectory(t, "aiden-peer-held-retired-");
    const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
    const channels: string[] = [];
    let live = true,
      retireOnReview = true;
    const funnel = createBotDeliveryFunnel({
      log,
      now: () => NOW,
      gate: {
        decide: async () => ({ kind: "defer", until: NOW + HOUR }),
        quietUntil: async () => undefined,
        reviewHeld: async () => {
          if (retireOnReview) live = false;
          return review ?? { kind: "now" };
        },
      },
      peerPublication: async () =>
        live
          ? {
              assertCurrent: async () => {
                if (!live) throw new Error("retired root");
              },
            }
          : undefined,
      mac: async () => {
        channels.push("mac");
      },
    });
    await funnel.deliver({
      botId: "bot:scout",
      class: "peer_result",
      dedupeKey: "held-final",
      requestId: "held-root",
      title: "Peer result",
      body: "Private old result",
      status: "succeeded",
    });
    await funnel.flush(NOW + HOUR);
    const [row, ...others] = await log.list("bot:scout");
    assert.deepEqual(others, [], "no limit note is published for the retired root");
    assert.equal(row?.releasedAt, undefined);
    assert.equal(row?.suppressed, undefined);
    assert.deepEqual(await log.due(undefined, NOW + 2 * HOUR), []);
    assert.deepEqual(channels, []);
    // Nothing was published, so a root that is current again resumes normally.
    live = true;
    retireOnReview = false;
    await funnel.flush(NOW + HOUR);
    assert.notEqual((await log.find("bot:scout", "held-final"))?.releasedAt, undefined);
  });
}

test("delivery history preserves 200 owed peer finals and admits a new row only after a delivery settles", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-delivery-capacity-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const log = createBotDeliveryLog({ profileDir: () => root });
  for (let n = 0; n < 200; n++)
    await log.append({
      botId: "bot:scout",
      class: n === 0 ? "digest" : "peer_result",
      peerRootIds: [`root-${n}`],
      requestId: `root-${n}`,
      dedupeKey: `root-${n}`,
      title: "Owed final",
      body: "Result",
      status: "succeeded",
      createdAt: NOW,
      deliverAfter: NOW + HOUR,
    });
  const pending = await log.list("bot:scout"),
    oldest = pending[199]!;
  await assert.rejects(
    log.append({
      botId: "bot:scout",
      class: "peer_result",
      peerRootIds: ["new-root"],
      requestId: "new-root",
      dedupeKey: "new-root",
      title: "New final",
      body: "New",
      status: "succeeded",
      createdAt: NOW,
      deliverAfter: NOW + HOUR,
    }),
    /No owed result was discarded/u,
  );
  assert.deepEqual(
    (await log.list("bot:scout")).map((row) => row.dedupeKey),
    pending.map((row) => row.dedupeKey),
  );
  await log.markSent("bot:scout", oldest.id, NOW + HOUR);
  await log.settlePeerReferences(
    "bot:scout",
    oldest.id,
    async (facts) => {
      assert.deepEqual(facts.pending, []);
      assert.deepEqual(facts.settled, ["root-0"]);
    },
    NOW + HOUR,
  );
  await log.append({
    botId: "bot:scout",
    class: "peer_result",
    peerRootIds: ["new-root"],
    requestId: "new-root",
    dedupeKey: "new-root",
    title: "New final",
    body: "New",
    status: "succeeded",
    createdAt: NOW,
    deliverAfter: NOW + HOUR,
  });
  assert.equal((await log.list("bot:scout")).length, 200);
  assert.equal(await log.find("bot:scout", oldest.dedupeKey), undefined);
  assert.ok(await log.find("bot:scout", "root-1"));
  assert.ok(await log.find("bot:scout", "new-root"));
});

test("a full queue of 200 owed peer finals drains without digest headroom and preserves an incomplete digest", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-full-flush-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const log = createBotDeliveryLog({ profileDir: () => root }),
    owed = new Set<string>(),
    channels: string[] = [];
  for (let n = 0; n < 200; n++) {
    owed.add(`root-${n}`);
    await log.append({
      botId: "bot:scout",
      class: "peer_result",
      peerRootIds: [`root-${n}`],
      requestId: `root-${n}`,
      dedupeKey: `root-${n}`,
      title: "Owed",
      body: "Result",
      status: "succeeded",
      createdAt: NOW,
      deliverAfter: NOW + HOUR,
    });
  }
  let failDigest = true;
  const ports = {
    log,
    gate: ALWAYS_NOW_GATE,
    now: () => NOW + HOUR,
    peerPublication: async () => ({ assertCurrent: async () => {} }),
    peerSettled: async (_bot: string, root: string) => {
      owed.delete(root);
    },
    mac: async (input: BotDeliveryInput) => {
      if (input.class === "digest" && failDigest) throw new Error("Temporary digest failure");
      channels.push(`mac:${input.class}`);
    },
  };
  await createBotDeliveryFunnel(ports).flush(NOW + HOUR);
  assert.deepEqual(channels, ["mac:peer_result"]);
  assert.equal(owed.size, 199);
  const digest = (await log.list("bot:scout")).find((row) => row.class === "digest")!;
  assert.equal(digest.sentAt, undefined);
  assert.equal(digest.peerRootIds?.length, 199);
  assert.equal((await log.list("bot:scout")).length, 200);
  await assert.rejects(
    log.append({
      botId: "bot:scout",
      class: "peer_result",
      peerRootIds: ["next"],
      requestId: "next",
      dedupeKey: "next",
      title: "Next",
      body: "Next",
      status: "succeeded",
      createdAt: NOW,
      deliverAfter: NOW + HOUR,
    }),
    /No owed result was discarded/u,
  );
  failDigest = false;
  await createBotDeliveryFunnel({
    ...ports,
    log: createBotDeliveryLog({ profileDir: () => root }),
  }).flush(NOW + HOUR);
  assert.equal(owed.size, 0);
  assert.deepEqual(channels, ["mac:peer_result", "mac:digest"]);
  await createBotDeliveryFunnel(ports).flush(NOW + HOUR);
  assert.equal(channels.length, 2);
  for (let n = 0; n < 2; n++)
    await log.append({
      botId: "bot:scout",
      class: "peer_result",
      peerRootIds: [`later-${n}`],
      requestId: `later-${n}`,
      dedupeKey: `later-${n}`,
      title: "Later",
      body: "Later",
      status: "succeeded",
      createdAt: NOW + HOUR,
      deliverAfter: NOW + 2 * HOUR,
    });
  assert.equal((await log.list("bot:scout")).length, 200);
});

test("a later pending row re-arms a shared passive root and settlement waits for every current reference", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-root-references-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const log = createBotDeliveryLog({ profileDir: () => root }),
    channels: string[] = [];
  let settled = false,
    fail = true;
  const ports = {
    log,
    gate: ALWAYS_NOW_GATE,
    now: () => NOW,
    peerPublication: async () => ({ assertCurrent: async () => {} }),
    peerSettled: async () => {
      settled = true;
    },
    peerPending: async () => {
      settled = false;
    },
    mac: async () => {
      if (fail) throw new Error("Temporary failure");
      channels.push("mac");
    },
  };
  // The earlier note really settled. A crash before final publication can
  // cause the retried root to acquire another day's note before its own row.
  await log.append({
    botId: "bot:scout",
    class: "digest",
    peerRootIds: ["shared-root"],
    dedupeKey: "old-note",
    title: "Old note",
    body: "Updates",
    status: "info",
    createdAt: NOW,
    deliverAfter: NOW,
    sentAt: NOW,
    peerSettledAt: NOW,
  });
  settled = true;
  await log.append({
    botId: "bot:scout",
    class: "digest",
    peerRootIds: ["shared-root"],
    dedupeKey: "new-note",
    title: "New note",
    body: "Updates",
    status: "info",
    createdAt: NOW,
    deliverAfter: NOW,
  });
  await createBotDeliveryFunnel(ports).deliver({
    botId: "bot:scout",
    class: "peer_result",
    requestId: "shared-root",
    dedupeKey: "suppressed-result",
    title: "Result",
    body: "Result",
    status: "succeeded",
    quiet: true,
  });
  assert.equal(settled, false);
  assert.deepEqual(channels, []);
  assert.equal((await log.find("bot:scout", "new-note"))?.peerSettledAt, undefined);
  fail = false;
  await createBotDeliveryFunnel({
    ...ports,
    log: createBotDeliveryLog({ profileDir: () => root }),
  }).flush(NOW);
  assert.equal(settled, true);
  assert.deepEqual(channels, ["mac"]);
  assert.ok((await log.list("bot:scout")).every((row) => row.peerSettledAt !== undefined));
});

test("bot_message final delivery is durable and deduplicated", async (t) => {
  const h = await harness();
  t.after(h.cleanup);
  const input: BotDeliveryInput = {
    botId: "bot:scout",
    class: "bot_message",
    dedupeKey: "message:delivery:final",
    title: "Scouts reply",
    body: "The final answer",
    status: "info",
  };
  assert.equal(await h.funnel.deliver(input), "sent");
  assert.equal(await h.funnel.deliver(input), "duplicate");
  assert.equal(h.calls.mac.length, 1);
  assert.equal((await h.log.list(input.botId))[0]?.class, "bot_message");
});

test("a deferred access issue retains its audience gate when flushed from the durable log", async (t) => {
  const h = await harness({ decide: async () => ({ kind: "defer", until: NOW + HOUR }) });
  t.after(h.cleanup);
  await h.funnel.deliver({
    botId: "bot:scout",
    class: "issue",
    dedupeKey: "issue:access_gate",
    title: "Allow Reports",
    body: "Prepare a summary.",
    status: "info",
    requiredCapability: "bot:access-requests",
  });
  assert.equal(h.calls.mac.length, 0);
  await h.funnel.flush(NOW + HOUR);
  assert.equal(h.calls.mac.length, 1);
  assert.equal(h.calls.mac[0]!.requiredCapability, "bot:access-requests");
  assert.equal(
    (await h.log.find("bot:scout", "issue:access_gate"))?.requiredCapability,
    "bot:access-requests",
  );
});

test("push fan-out still fires when desktop focus suppresses the local Mac banner", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-delivery-push-focus-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const macCalls: string[] = [];
  const pushCalls: string[] = [];
  const funnel = createBotDeliveryFunnel({
    log,
    gate: ALWAYS_NOW_GATE,
    inFront: () => true,
    now: () => NOW,
    mac: async (input) => {
      macCalls.push(input.dedupeKey);
    },
    push: (input) => {
      pushCalls.push(input.dedupeKey);
    },
  });
  const outcome = await funnel.deliver(routineResult({ dedupeKey: "focused-1" }));
  assert.equal(outcome, "suppressed");
  assert.deepEqual(macCalls, [], "Mac banner is suppressed while Bot chat is focused");
  assert.deepEqual(pushCalls, ["focused-1"], "mobile push still fires while desktop is focused");
});

test("external disk edits and removals invalidate the stat-stamped delivery cache immediately, and caller mutations never corrupt cached rows", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-delivery-cache-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const botId = "bot:scout";
  const filePath = path.join(botSessionDirectory(profile, botId), BOT_DELIVERIES_FILE);

  const { row } = await log.append({
    botId,
    class: "peer_result",
    dedupeKey: "peer:1",
    requestId: "root-1",
    peerRootIds: ["root-1"],
    title: "Original title",
    body: "Original body",
    status: "succeeded",
    createdAt: NOW,
    deliverAfter: NOW,
    sentAt: NOW,
  });

  // Mutating returned rows from append/list/find/due must not mutate cached state.
  row.title = "Mutated append";
  row.peerRootIds?.push("mutated-append");

  const listed = await log.list(botId);
  assert.equal(listed[0]?.title, "Original title");
  assert.deepEqual(listed[0]?.peerRootIds, ["root-1"]);
  listed[0]!.title = "Mutated list";
  listed[0]!.peerRootIds?.push("mutated-list");

  const found = await log.find(botId, "peer:1");
  assert.equal(found?.title, "Original title");
  assert.deepEqual(found?.peerRootIds, ["root-1"]);
  found!.title = "Mutated find";

  const dueRows = await log.due(undefined, NOW);
  assert.equal(dueRows[0]?.title, "Original title");
  dueRows[0]!.title = "Mutated due";

  assert.equal((await log.list(botId))[0]?.title, "Original title");

  // External atomic replace with identical byte length (changes inode / ctimeNs).
  const editedA: BotDeliveryRow[] = [
    {
      id: row.id,
      botId,
      class: "peer_result",
      dedupeKey: "peer:1",
      requestId: "root-1",
      peerRootIds: ["root-1"],
      title: "Externally ed!",
      body: "Original body",
      status: "succeeded",
      createdAt: NOW,
      deliverAfter: NOW,
      sentAt: NOW,
    },
  ];
  const staged = `${filePath}.external`;
  await writeFile(staged, JSON.stringify(editedA), "utf8");
  await rename(staged, filePath);

  assert.equal((await log.find(botId, "peer:1"))?.title, "Externally ed!");
  assert.equal((await log.due(undefined, NOW))[0]?.title, "Externally ed!");

  // External in-place overwrite with different length.
  const editedB: BotDeliveryRow[] = [
    {
      ...editedA[0]!,
      title: "Second external edit with longer title",
    },
  ];
  await writeFile(filePath, JSON.stringify(editedB), "utf8");
  assert.equal((await log.list(botId))[0]?.title, "Second external edit with longer title");

  // External deletion (ENOENT) immediately evicts cache.
  await rm(filePath);
  assert.deepEqual(await log.list(botId), []);
  assert.equal(await log.find(botId, "peer:1"), undefined);
  assert.deepEqual(await log.due(undefined, NOW), []);
});

test("forgetBot evicts cached rows immediately and never serves stale deliveries", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-delivery-forget-cache-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });

  await log.append({
    botId: "bot:scout",
    class: "routine_result",
    dedupeKey: "routine:1",
    title: "Warm cached row",
    body: "Body",
    status: "succeeded",
    createdAt: NOW,
    deliverAfter: NOW,
    sentAt: NOW,
  });
  // Warm the in-memory cache via list + due.
  assert.equal((await log.list("bot:scout")).length, 1);
  assert.equal((await log.due(undefined, NOW)).length, 1);

  await log.forgetBot("bot:scout");

  assert.deepEqual(await log.list("bot:scout"), []);
  assert.equal(await log.find("bot:scout", "routine:1"), undefined);
  assert.deepEqual(await log.due(undefined, NOW), []);
});

test("botIds excludes symlinked directories, dot-prefixed entries, and regular files", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-delivery-botids-");
  const botsRoot = path.join(profile, "bots");
  const outsideTarget = path.join(profile, "outside-target");
  await mkdir(botsRoot, { recursive: true, mode: 0o700 });
  await mkdir(outsideTarget, { recursive: true, mode: 0o700 });
  await mkdir(path.join(botsRoot, "bot~3areal"), { recursive: true, mode: 0o700 });
  await mkdir(path.join(botsRoot, ".staging-dir"), { recursive: true, mode: 0o700 });
  await writeFile(path.join(botsRoot, "bot~3afile"), "not a directory", "utf8");
  await symlink(outsideTarget, path.join(botsRoot, "bot~3asymlink"), "dir");

  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  assert.deepEqual(await log.botIds(), ["bot:real"]);
});

test("flushBot settles covered peer rows only when their covering digest was sent", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-delivery-covered-by-");
  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const botId = "bot:scout";
  const settledRoots: string[] = [];

  await log.append({
    botId,
    class: "digest",
    dedupeKey: "digest:sent",
    title: "Sent digest",
    body: "Updates",
    status: "info",
    createdAt: NOW,
    deliverAfter: NOW,
    sentAt: NOW,
  });
  const { row: unsentDigest } = await log.append({
    botId,
    class: "digest",
    dedupeKey: "digest:unsent",
    title: "Unsent digest",
    body: "Updates",
    status: "info",
    createdAt: NOW,
    deliverAfter: NOW,
  });

  // Multiple rows covered by sent, unsent, and missing digests, plus an uncovered sent row.
  for (let i = 0; i < 12; i++) {
    const mode = i % 4;
    await log.append({
      botId,
      class: "peer_result",
      dedupeKey: `peer:${i}`,
      requestId: `root-${i}`,
      peerRootIds: [`root-${i}`],
      title: `Peer ${i}`,
      body: "Body",
      status: "succeeded",
      createdAt: NOW - i * 1_000,
      deliverAfter: NOW - i * 1_000,
      sentAt: NOW,
      ...(mode === 0
        ? { coveredBy: "digest:sent" }
        : mode === 1
          ? { coveredBy: "digest:unsent" }
          : mode === 2
            ? { coveredBy: "digest:missing" }
            : {}),
    });
  }

  let failUnsentDigest = true;
  const funnel = createBotDeliveryFunnel({
    log,
    gate: ALWAYS_NOW_GATE,
    now: () => NOW,
    peerPublication: async () => ({ assertCurrent: async () => {} }),
    peerSettled: async (_bot, root) => {
      settledRoots.push(root);
    },
    mac: async (input) => {
      if (input.dedupeKey === "digest:unsent" && failUnsentDigest) {
        throw new Error("Digest still failing");
      }
    },
  });

  await funnel.flush(NOW);
  // mode 0 (0,4,8: covered by sent digest) and mode 3 (3,7,11: uncovered sent) settle.
  // mode 1 (1,5,9: covered by unsent digest) and mode 2 (2,6,10: missing digest) stay unsettled.
  assert.deepEqual([...new Set(settledRoots)].sort(), [
    "root-0",
    "root-11",
    "root-3",
    "root-4",
    "root-7",
    "root-8",
  ]);

  // Once the unsent digest goes out, mode 1 settles on the next flush while mode 2 stays unsettled.
  failUnsentDigest = false;
  await funnel.flush(NOW);
  await funnel.flush(NOW);
  assert.equal((await log.find(botId, unsentDigest.dedupeKey))?.sentAt, NOW);
  assert.deepEqual([...new Set(settledRoots)].sort(), [
    "root-0",
    "root-1",
    "root-11",
    "root-3",
    "root-4",
    "root-5",
    "root-7",
    "root-8",
    "root-9",
  ]);
});

test("due and flush handle 100 bots x 200 rows deterministically with bounded concurrency and per-bot serialization", async (t) => {
  const profile = await temporaryDirectory(t, "aiden-delivery-scale-100x200-");
  const botCount = 100;
  const rowsPerBot = 200;
  const heldBots = new Set<string>();

  for (let b = 0; b < botCount; b++) {
    const botId = `bot:00000000-0000-4000-8000-${String(b).padStart(12, "0")}`;
    const botDir = botSessionDirectory(profile, botId);
    await mkdir(botDir, { recursive: true, mode: 0o700 });
    const rows: BotDeliveryRow[] = [];
    for (let r = 0; r < rowsPerBot; r++) {
      // Deliberately create createdAt ties across bots to exercise deterministic ID tie-breaking.
      const createdAt = NOW - (rowsPerBot - r) * 60_000;
      const isHeld = b < 20 && r === rowsPerBot - 1;
      if (isHeld) heldBots.add(botId);
      rows.push({
        id: `row-${String(b).padStart(3, "0")}-${String(r).padStart(3, "0")}`,
        botId,
        class: "routine_result",
        dedupeKey: `routine:r1:${r}`,
        title: `Digest ${b}-${r}`,
        body: `Body ${b}-${r}`,
        status: "succeeded",
        createdAt,
        deliverAfter: isHeld ? createdAt + 30_000 : createdAt,
        ...(isHeld ? {} : { sentAt: createdAt + 100 }),
      });
    }
    await writeFile(path.join(botDir, BOT_DELIVERIES_FILE), JSON.stringify(rows), "utf8");
  }

  const log = createBotDeliveryLog({ profileDir: () => profile, now: () => NOW });
  const coldDue = await log.due(NOW - HOUR, NOW);
  const warmDue = await log.due(NOW - HOUR, NOW);

  assert.equal(coldDue.length, BOT_DELIVERIES_DUE_MAX);
  assert.deepEqual(
    warmDue.map((row) => row.id),
    coldDue.map((row) => row.id),
    "warm cached due() matches cold due() identically",
  );

  // Verify strict descending createdAt and ascending ID tie-break ordering.
  for (let i = 1; i < warmDue.length; i++) {
    const prev = warmDue[i - 1]!;
    const curr = warmDue[i]!;
    assert.ok(
      prev.createdAt > curr.createdAt ||
        (prev.createdAt === curr.createdAt && prev.id.localeCompare(curr.id) <= 0),
    );
  }

  // Verify flush() processes held rows concurrently across bots while respecting per-bot serialization.
  let inFlight = 0;
  let maxInFlight = 0;
  const activePerBot = new Map<string, number>();
  const flushedBots = new Set<string>();
  const funnel = createBotDeliveryFunnel({
    log,
    gate: ALWAYS_NOW_GATE,
    now: () => NOW,
    mac: async (input) => {
      const botActive = (activePerBot.get(input.botId) ?? 0) + 1;
      activePerBot.set(input.botId, botActive);
      assert.equal(botActive, 1, `concurrent mac send on same bot ${input.botId}`);
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((resolve) => setTimeout(resolve, 15));
      inFlight -= 1;
      activePerBot.set(input.botId, botActive - 1);
      flushedBots.add(input.botId);
    },
  });

  // Also issue a concurrent deliver() for one of the held bots to prove per-bot lane serialization.
  const contendedBot = [...heldBots][0]!;
  await Promise.all([
    funnel.flush(NOW),
    funnel.deliver(
      routineResult({
        botId: contendedBot,
        dedupeKey: "routine:concurrent-extra",
      }),
    ),
  ]);

  assert.equal(flushedBots.size, heldBots.size, "every held bot flushed");
  assert.ok(maxInFlight > 1, `expected parallel bot flush, observed maxInFlight=${maxInFlight}`);
  assert.ok(maxInFlight <= 16, `expected bounded concurrency <= 16, observed ${maxInFlight}`);
});
