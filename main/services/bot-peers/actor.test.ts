import test from "node:test";
import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createBotCapabilityStore } from "../bot-capability-store.js";
import { createBotCapabilityOpaqueKeyStore } from "../bot-capability-key-store.js";
import {
  createBotCapabilityStateCheckpoint,
  type BotCapabilityBootstrapMarkerState,
} from "../bot-capability-state-checkpoint.js";
import {
  createBotPeerService,
  type BotPeerHostIdentity,
  type BotPeerRuntimeReceipt,
  type BotPeerServiceOptions,
} from "./service.js";
import {
  inspectBotPeerInputOrigin,
  issueBotPeerSource,
  type BotPeerSourceFacts,
  type BotPeerExecutionBinding,
} from "./authority.js";
import type { AssistantMessage } from "@earendil-works/pi-ai";
const digest = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
async function fixture(t: test.TestContext) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-actor-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  let anchor: string | null = null,
    marker: BotCapabilityBootstrapMarkerState | null = null;
  const store = createBotCapabilityStore({
    root: () => dir,
    checkpoint: createBotCapabilityStateCheckpoint({
      root: () => dir,
      keyStore: createBotCapabilityOpaqueKeyStore({ root: () => dir }),
      anchor: {
        load: async () => anchor,
        store: async (next, prior) => {
          assert.equal(anchor, prior);
          anchor = next;
        },
      },
      bootstrapMarker: {
        load: async () => marker,
        store: async (next, prior) => {
          assert.deepEqual(marker, prior);
          marker = next;
        },
      },
      inspectInitialBootstrap: async () => "clean" as const,
    }),
  });
  await store.initialize();
  const bots = new Map<string, BotPeerHostIdentity>(
    ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"].map((botId) => [
      botId,
      { botId, name: botId, incarnation: `inc-${botId}`, active: true },
    ]),
  );
  const states = new Map<string, "idle" | "running" | "paused" | "interrupted" | "unavailable">(),
    records = new Map<string, BotPeerRuntimeReceipt>(),
    bindings = new Map<string, BotPeerExecutionBinding>(),
    sent: string[] = [],
    stopCalls: string[] = [],
    rows: string[] = [],
    finals: Parameters<BotPeerServiceOptions["final"]>[0][] = [],
    proofs = new Set<string>(),
    reserved = new Set<string>(),
    roots = new Map<string, { id: string; expiresAt: number }>();
  let time = 1000,
    index = 10,
    lost = false,
    stopOutcome: "stopped" | "uncertain" | "mixed_inputs" = "stopped";
  const options: BotPeerServiceOptions = {
    persistence: {
      read: () => store.getPeerMessagingState(),
      write: async (...args) => {
        await store.savePeerMessagingState(...args);
        if (lost) {
          lost = false;
          throw new Error("crash after publication");
        }
      },
    },
    identity: async (id) => bots.get(id),
    directory: async () => [...bots.values()],
    verifiedReply: async (bot, claim, task, hash) => proofs.has(`${bot}:${claim}:${task}:${hash}`),
    root: async (source) => {
      const key = `${source.botId}:${source.requestId}`;
      if (!roots.has(key))
        roots.set(key, { id: `root_${digest(key)}`, expiresAt: time + 86400000 });
      return roots.get(key)!;
    },
    runtime: {
      state: async (bot) => states.get(bot) ?? "idle",
      admit: async (bot, input) => {
        const proof = inspectBotPeerInputOrigin(input.peerOrigin);
        assert.equal(proof.botId, bot);
        await proof.assertCurrent();
        const key = `${bot}:${input.requestId}`;
        if (!records.has(key)) {
          index++;
          sent.push(key);
          records.set(key, {
            submissionId: String(index),
            entryId: String(index + 100),
            state: "queued",
          });
          bindings.set(key, proof.binding);
        }
        return { submissionId: records.get(key)!.submissionId };
      },
      receipt: async (bot, id) => records.get(`${bot}:${id}`),
      stop: async (bot, id) => {
        stopCalls.push(`${bot}:${id}`);
        if (stopOutcome === "stopped") {
          for (const [key, value] of records)
            if (
              key.startsWith(`${bot}:`) &&
              value.submissionId === id &&
              !["completed", "failed", "cancelled"].includes(value.state)
            )
              value.state = "cancelled";
        }
        return stopOutcome;
      },
      row: async (bot, id, _row, publication) => {
        await publication?.assertCurrent();
        if (!rows.includes(`${bot}:${id}`)) rows.push(`${bot}:${id}`);
      },
      evidence: async () => undefined,
    },
    links: {
      reserve: async (id) => {
        reserved.add(id);
      },
      activate: async (id) => {
        assert.ok(reserved.has(id));
      },
      outcome: async () => {},
    },
    final: async (input, publication) => {
      await publication?.assertCurrent();
      if (!finals.some((row) => row.rootId === input.rootId)) finals.push(input);
    },
    available: () => true,
    now: () => time,
  };
  let service = createBotPeerService(options);
  const life = () => ({ signal: new AbortController().signal, assertCurrent() {} });
  async function approve(a: string, b: string) {
    const result = await service.mutate(
      a,
      {
        action: "approve",
        botId: a,
        mutationId: randomUUID(),
        expectedRevision: (await service.settings(a)).revision,
        catalogRevision: (await service.catalog(a)).revision,
        peerBotId: b,
      },
      life(),
    );
    assert.equal(result.ok, true);
    return (await service.settings(a)).pairs.find((pair) => pair.peer.botId === b)!.id;
  }
  function source(
    botId = "A",
    peer?: BotPeerExecutionBinding,
    callId = randomUUID(),
    rootRequest = "person1",
  ) {
    const requestId = peer ? `peer:${peer.deliveryId}` : rootRequest,
      facts: BotPeerSourceFacts = {
        botId,
        botIncarnation: `inc-${botId}`,
        claimId: `claim_${botId}_${peer?.deliveryId ?? rootRequest}`,
        requestId,
        scopeId: `scope_${botId}`,
        taskId: String(++index),
        callId,
        submissionId: String(index + 1000),
        entryId: String(index + 2000),
        root: peer?.root ?? { botId, requestId },
        ...(peer ? { peer } : {}),
      };
    return {
      facts,
      token: issueBotPeerSource({
        facts,
        signal: new AbortController().signal,
        assertCurrent: async () => {},
      }),
    };
  }
  async function reply(bot: string, requestId: string, text: string) {
    const record = records.get(`${bot}:${requestId}`)!;
    assert.ok(record);
    const message = {
        role: "assistant",
        content: [{ type: "text", text }],
        api: "openai-responses",
        provider: "fake",
        model: "fake",
        usage: {
          input: 1,
          output: 1,
          cacheRead: 0,
          cacheWrite: 0,
          totalTokens: 2,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
        },
        stopReason: "stop",
        timestamp: time,
      } as AssistantMessage,
      claimId = `reply_${bot}_${record.submissionId}`,
      taskId = String(++index);
    proofs.add(`${bot}:${claimId}:${taskId}:${digest(message)}`);
    record.state = "completed";
    record.responseDigest = digest(message);
    record.resultEntryId = String(index + 3000);
    await service.observeReply({ botId: bot, claimId, requestId, taskId, message });
  }
  return {
    store,
    bots,
    states,
    records,
    bindings,
    sent,
    stopCalls,
    rows,
    finals,
    service,
    approve,
    source,
    reply,
    life,
    options,
    get current() {
      return service;
    },
    reopen() {
      service = createBotPeerService(options);
      return service;
    },
    advance(ms: number) {
      time += ms;
    },
    lose() {
      lost = true;
    },
    setStop(value: typeof stopOutcome) {
      stopOutcome = value;
    },
  };
}
test("published source intent replays once, holds a paused recipient, then returns one authentic final through recovery", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    source = f.source();
  f.states.set("B", "paused");
  const body = {
    peerId: pair,
    kind: "request" as const,
    title: "Check",
    text: "Verify the release",
  };
  f.lose();
  await assert.rejects(f.current.accept(source.token, body));
  f.reopen();
  const accepted = await f.current.accept(source.token, body);
  assert.equal(accepted.replayed, true);
  await f.current.reconcile();
  assert.equal(f.sent.length, 0);
  f.states.set("B", "idle");
  await f.current.reconcile();
  assert.equal(f.sent.length, 1);
  const request = f.sent[0]!.slice(2);
  await f.reply("B", request, "Verified with evidence");
  await f.current.reconcile();
  assert.equal(f.sent.length, 2);
  assert.ok(f.sent[1]!.startsWith("A:peer:return_"));
  f.reopen();
  await f.current.reconcile();
  assert.equal(f.sent.length, 2);
  await f.reply("A", f.sent[1]!.slice(2), "The release is verified.");
  await f.current.reconcile();
  await f.current.reconcile();
  assert.equal(f.finals.length, 1);
  assert.equal(f.finals[0]!.text, "The release is verified.");
  assert.equal(f.finals[0]!.status, "succeeded");
  assert.equal((await f.current.exchange("A", accepted.exchangeId))?.returnState, "delivered");
  await assert.rejects(f.current.accept(source.token, { ...body, text: "changed" }));
});
test("revocation aborts only its branch and protected Stop remains retryable after 24h without cancelling an unrelated input", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    other = await f.approve("A", "C"),
    a = await f.current.accept(f.source().token, {
      peerId: pair,
      kind: "request",
      title: "B work",
      text: "Check B",
    }),
    c = await f.current.accept(f.source("A", undefined, randomUUID(), "person2").token, {
      peerId: other,
      kind: "request",
      title: "C work",
      text: "Check C",
    });
  await f.current.reconcile();
  const bkey = f.sent.find((key) => key.startsWith("B:"))!,
    ckey = f.sent.find((key) => key.startsWith("C:"))!,
    blease = await f.current.executionLease(f.bindings.get(bkey)!),
    clease = await f.current.executionLease(f.bindings.get(ckey)!);
  t.after(() => {
    blease.release();
    clease.release();
  });
  f.records.set("B:unrelated-person", { submissionId: "9999", entryId: "9998", state: "queued" });
  f.setStop("uncertain");
  const detail = (await f.current.exchange("A", a.exchangeId))!,
    command = {
      botId: "A",
      exchangeId: a.exchangeId,
      mutationId: randomUUID(),
      expectedRevision: detail.revision,
    };
  const first = await f.current.stop("A", a.exchangeId, command, f.life());
  assert.equal(first.ok, true);
  if (first.ok) assert.equal(first.exchange.lastStop?.state, "uncertain");
  f.advance(86400001);
  f.reopen();
  const replay = await f.current.stop("A", a.exchangeId, command, f.life());
  assert.equal(replay.ok, true);
  if (replay.ok) assert.equal(replay.replayed, true);
  assert.equal(f.records.get("B:unrelated-person")?.state, "queued");
  assert.equal((await f.current.exchange("A", c.exchangeId))?.result, undefined);
  const settings = await f.service.settings("A"),
    p = settings.pairs.find((row) => row.id === pair)!;
  await f.service.mutate(
    "A",
    {
      action: "revoke",
      botId: "A",
      mutationId: randomUUID(),
      expectedRevision: settings.revision,
      pairId: p.id,
      pairRevision: p.revision,
    },
    f.life(),
  );
  assert.equal(blease.signal.aborted, true);
  assert.equal(clease.signal.aborted, false);
});
test("three hops are bounded before recipient admission; FYI never starts a model", async (t) => {
  const f = await fixture(t),
    ab = await f.approve("A", "B"),
    bc = await f.approve("B", "C"),
    cd = await f.approve("C", "D"),
    de = await f.approve("D", "E"),
    source = f.source();
  const a = await f.current.accept(source.token, {
    peerId: ab,
    kind: "request",
    title: "one",
    text: "one",
  });
  await f.current.reconcile();
  const b = f.bindings.get(f.sent.find((key) => key.startsWith("B:"))!)!,
    csource = f.source("B", b),
    second = await f.current.accept(csource.token, {
      peerId: bc,
      kind: "request",
      title: "two",
      text: "two",
    });
  await f.current.reconcile();
  const c = f.bindings.get(f.sent.find((key) => key.startsWith("C:"))!)!;
  await f.current.accept(f.source("C", c).token, {
    peerId: cd,
    kind: "request",
    title: "three",
    text: "three",
  });
  await f.current.reconcile();
  const d = f.bindings.get(f.sent.find((key) => key.startsWith("D:"))!)!;
  await assert.rejects(
    f.current.accept(f.source("D", d).token, {
      peerId: de,
      kind: "request",
      title: "four",
      text: "four",
    }),
    /three-hop/u,
  );
  await f.current.accept(f.source("B", b).token, {
    peerId: ab,
    kind: "fyi",
    exchangeId: a.exchangeId,
    title: "Status",
    text: "Still checking",
  });
  const count = f.sent.length;
  await f.current.reconcile();
  assert.equal(f.sent.length, count);
  assert.ok((await f.current.exchanges("B")).exchanges.some((row) => row.kind === "fyi"));
  assert.equal((await f.current.exchange("B", second.exchangeId))?.direction, "sent");
});

test("eight requests per root and eight unfinished inbound requests refuse before a ninth recipient effect", async (t) => {
  const f = await fixture(t),
    pairs = new Map<string, string>();
  for (const bot of ["B", "C", "D", "E", "F", "G", "H", "I", "J"])
    pairs.set(bot, await f.approve("A", bot));
  for (const bot of ["B", "C", "D", "E", "F", "G", "H", "I"])
    await f.current.accept(f.source().token, {
      peerId: pairs.get(bot)!,
      kind: "request",
      title: bot,
      text: "Check your assigned detail",
    });
  await assert.rejects(
    f.current.accept(f.source().token, {
      peerId: pairs.get("J")!,
      kind: "request",
      title: "ninth",
      text: "No ninth request",
    }),
    /eight-request/u,
  );
  assert.equal(f.sent.length, 0);
  const g = await fixture(t),
    pair = await g.approve("A", "B");
  for (let n = 0; n < 8; n++)
    await g.current.accept(g.source("A", undefined, randomUUID(), `person${n}`).token, {
      peerId: pair,
      kind: "request",
      title: `Work ${n}`,
      text: "Independent accepted task",
    });
  await assert.rejects(
    g.current.accept(g.source("A", undefined, randomUUID(), "person9").token, {
      peerId: pair,
      kind: "request",
      title: "overflow",
      text: "No effect",
    }),
    /eight unfinished/u,
  );
  assert.equal(g.sent.length, 0);
  assert.equal((await g.current.exchanges("B")).exchanges.length, 8);
});

test("an old exact Stop replays its own protected outcome after a later device decision", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    accepted = await f.current.accept(f.source().token, {
      peerId: pair,
      kind: "request",
      title: "Check",
      text: "Verify",
    });
  await f.current.reconcile();
  f.setStop("mixed_inputs");
  const row = (await f.current.exchange("A", accepted.exchangeId))!,
    first = {
      botId: "A",
      exchangeId: row.id,
      mutationId: randomUUID(),
      expectedRevision: row.revision,
    };
  const blocked = await f.current.stop("A", row.id, first, f.life());
  assert.equal(blocked.ok, true);
  if (blocked.ok) assert.equal(blocked.exchange.lastStop?.state, "blocked");
  f.setStop("stopped");
  const latest = (await f.current.exchange("B", row.id))!,
    second = {
      botId: "B",
      exchangeId: row.id,
      mutationId: randomUUID(),
      expectedRevision: latest.revision,
    };
  const stopped = await f.current.stop("B", row.id, second, f.life());
  assert.equal(stopped.ok, true);
  if (stopped.ok) assert.equal(stopped.exchange.lastStop?.state, "stopped");
  const count = f.stopCalls.length;
  f.reopen();
  const replay = await f.current.stop("A", row.id, first, f.life());
  assert.equal(replay.ok, true);
  if (replay.ok) {
    assert.equal(replay.exchange.lastStop?.mutationId, first.mutationId);
    assert.equal(replay.exchange.lastStop?.state, "blocked");
  }
  assert.equal(f.stopCalls.length, count);
  assert.equal((await f.current.exchange("A", row.id))?.lastStop?.mutationId, second.mutationId);
});
test(
  "512 protected owner decisions refuse fresh Stop without evicting an unresolved Stop after 24 hours",
  { timeout: 30000 },
  async (t) => {
    const f = await fixture(t),
      pair = await f.approve("A", "B"),
      one = await f.current.accept(f.source().token, {
        peerId: pair,
        kind: "request",
        title: "One",
        text: "Verify one",
      }),
      two = await f.current.accept(f.source("A", undefined, randomUUID(), "person2").token, {
        peerId: pair,
        kind: "request",
        title: "Two",
        text: "Verify two",
      });
    await f.current.reconcile();
    f.setStop("uncertain");
    const row = (await f.current.exchange("A", one.exchangeId))!,
      command = {
        botId: "A",
        exchangeId: row.id,
        mutationId: randomUUID(),
        expectedRevision: row.revision,
      };
    assert.equal((await f.current.stop("A", row.id, command, f.life())).ok, true);
    // Seed previously authenticated owner receipts without performing 510
    // unrelated disk transactions in this capacity scenario.
    const saved = (await f.store.getPeerMessagingState())!,
      history = JSON.parse(saved) as { receipts: unknown[] };
    for (let n = 0; n < 510; n++) {
      const command = {
        action: "describe",
        botId: "A",
        mutationId: randomUUID(),
        expectedRevision: `past-${n}`,
        routingDescription: `Routing ${n}`,
      };
      history.receipts.push({
        id: command.mutationId,
        signature: digest(command),
        botId: "A",
        expiresAt: 86401000,
      });
    }
    await f.store.savePeerMessagingState(
      saved,
      JSON.stringify(history),
      async () => {},
      () => true,
    );
    const other = (await f.current.exchange("A", two.exchangeId))!,
      refused = await f.current.stop(
        "A",
        other.id,
        {
          botId: "A",
          exchangeId: other.id,
          mutationId: randomUUID(),
          expectedRevision: other.revision,
        },
        f.life(),
      );
    assert.equal(refused.ok, false);
    if (!refused.ok) assert.equal(refused.code, "history_full");
    f.advance(86400001);
    f.reopen();
    const replay = await f.current.stop("A", row.id, command, f.life());
    assert.equal(replay.ok, true);
    if (replay.ok) {
      assert.equal(replay.replayed, true);
      assert.equal(replay.exchange.lastStop?.mutationId, command.mutationId);
      assert.equal(replay.exchange.lastStop?.state, "uncertain");
    }
    assert.equal((await f.current.exchange("A", other.id))?.lastStop, undefined);
  },
);
test("a revoked pair aborts its active lease even when its successful publication response is lost", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B");
  await f.current.accept(f.source().token, {
    peerId: pair,
    kind: "request",
    title: "Check",
    text: "Verify",
  });
  await f.current.reconcile();
  const lease = await f.current.executionLease(f.bindings.get(f.sent[0]!)!);
  t.after(() => lease.release());
  const current = await f.current.settings("A"),
    row = current.pairs[0]!;
  f.lose();
  const result = await f.current.mutate(
    "A",
    {
      action: "revoke",
      botId: "A",
      mutationId: randomUUID(),
      expectedRevision: current.revision,
      pairId: row.id,
      pairRevision: row.revision,
    },
    f.life(),
  );
  assert.equal(result.ok, false);
  assert.equal((await f.current.settings("A")).pairs.length, 0);
  assert.equal(lease.signal.aborted, true);
  await assert.rejects(lease.revalidate());
});

test("reserved terminal capacity includes JSON-escaped provider text and honestly truncates it", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    accepted = await f.current.accept(f.source().token, {
      peerId: pair,
      kind: "request",
      title: "Check",
      text: "Verify",
    });
  await f.current.reconcile();
  await f.reply("B", f.sent[0]!.slice(2), "\u0001".repeat(16000));
  await f.current.reconcile();
  const detail = await f.current.exchange("A", accepted.exchangeId);
  assert.equal(detail?.result?.outcome, "completed");
  assert.equal(detail?.result?.truncated, true);
  assert.ok(Buffer.byteLength(JSON.stringify(detail!.result!.text)) < 17000);
  assert.equal(f.sent.length, 2, "the already reserved terminal return can still be admitted");
});

test("a pending request expires even while its initiating Bot is paused, without activating either Bot", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    accepted = await f.current.accept(f.source().token, {
      peerId: pair,
      kind: "request",
      title: "Check",
      text: "Verify",
    });
  f.states.set("A", "paused");
  f.states.set("B", "paused");
  await f.current.reconcile();
  assert.equal(f.sent.length, 0);
  assert.equal((await f.current.exchange("A", accepted.exchangeId))?.result, undefined);
  f.advance(86400001);
  await f.current.reconcile();
  const expired = await f.current.exchange("A", accepted.exchangeId);
  assert.equal(expired?.state, "expired");
  assert.equal(expired?.result?.outcome, "expired");
  assert.equal(f.sent.length, 0);
  assert.equal(expired?.returnState, "waiting");
});

test("retired final and passive rows never cross a recreated Bot identity, while the live counterpart can settle", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    accepted = await f.current.accept(f.source().token, {
      peerId: pair,
      kind: "request",
      title: "Private task",
      text: "Old private request",
    });
  await f.current.reconcile();
  await f.reply(
    "B",
    f.sent.find((row) => row.startsWith("B:"))!.slice(2),
    "Old confidential result",
  );
  await f.current.reconcile();
  await f.reply(
    "A",
    f.sent.find((row) => row.startsWith("A:"))!.slice(2),
    "Old confidential final",
  );
  const rows = f.rows.filter((row) => row.startsWith("A:")).length;
  await f.current.forgetBot("A");
  f.bots.get("A")!.incarnation = "new-inc-A";
  f.reopen();
  await f.current.reconcile();
  assert.equal(f.finals.length, 0);
  assert.equal(f.rows.filter((row) => row.startsWith("A:")).length, rows);
  assert.equal((await f.current.exchanges("A")).exchanges.length, 0);
  assert.equal(
    (await f.current.exchange("B", accepted.exchangeId))?.result?.text,
    "Old confidential result",
  );
  assert.equal(await f.current.evidence("B", accepted.exchangeId, "source"), undefined);
  assert.equal(await f.current.ownsFinal("A", "person1"), false);
});
test("a final that awaited its host is fenced if that Bot retires before publication", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B");
  await f.current.accept(f.source().token, {
    peerId: pair,
    kind: "request",
    title: "Private task",
    text: "Old request",
  });
  await f.current.reconcile();
  await f.reply("B", f.sent[0]!.slice(2), "Verified old result");
  await f.current.reconcile();
  await f.reply("A", f.sent[1]!.slice(2), "Verified old final");
  const publish = f.options.final;
  let crossed = false;
  f.options.final = async (input, publication) => {
    if (!crossed) {
      crossed = true;
      await f.current.forgetBot("A");
      f.bots.get("A")!.incarnation = "new-inc-A";
    }
    await publish(input, publication);
  };
  await f.current.reconcile();
  assert.equal(crossed, true);
  assert.equal(f.finals.length, 0);
  assert.equal((await f.current.exchanges("A")).exchanges.length, 0);
});
test("replacement recipients receive no delayed metadata, evidence, linked Stop or input from an old exchange", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    accepted = await f.current.accept(f.source().token, {
      peerId: pair,
      kind: "request",
      title: "Private task",
      text: "Old request",
    });
  const publication = f.options.runtime.row;
  let crossed = false;
  f.options.runtime.row = async (bot, id, row, guard) => {
    if (bot === "B" && !crossed) {
      crossed = true;
      f.bots.get("B")!.incarnation = "new-inc-B";
    }
    await publication(bot, id, row, guard);
  };
  await f.current.reconcile();
  assert.equal(f.sent.length, 1);
  await f.current
    .accept(f.source("A", undefined, randomUUID()).token, {
      peerId: pair,
      kind: "status",
      exchangeId: accepted.exchangeId,
      title: "Update",
      text: "Before replacing B",
    })
    .catch(() => {});
  // The first request was legitimately admitted before the recipient was replaced.
  // Any later observation of that same row must leave its new identity untouched.
  f.bots.get("B")!.incarnation = "new-inc-B";
  const rows = f.rows.filter((row) => row.startsWith("B:")).length,
    stops = f.stopCalls.length,
    effects = f.sent.filter((row) => row.startsWith("B:")).length;
  f.reopen();
  await f.current.reconcile();
  assert.equal(f.rows.filter((row) => row.startsWith("B:")).length, rows);
  assert.equal(f.stopCalls.length, stops);
  assert.equal(f.sent.filter((row) => row.startsWith("B:")).length, effects);
  assert.equal((await f.current.exchanges("B")).exchanges.length, 0);
  assert.equal(await f.current.evidence("A", accepted.exchangeId, "result"), undefined);
});

test("full retained exchange history refuses before reserving another linked item and remains readable", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B");
  await f.current.accept(f.source().token, {
    peerId: pair,
    kind: "request",
    title: "Past task",
    text: "Past work",
  });
  const prior = (await f.store.getPeerMessagingState())!,
    saved = JSON.parse(prior),
    template = saved.exchanges[0],
    root = saved.roots[0];
  saved.exchanges = [];
  saved.roots = [];
  // Thirty-two completed roots, each with its one request and 31 permitted
  // interim rows, fill retained history without unfinished work or eviction.
  for (let group = 0; group < 32; group++) {
    const rootId = `history-root-${group}`,
      first = `history-${group}-0`,
      source = { ...root.source, requestId: `past-person-${group}` };
    saved.roots.push({
      ...root,
      id: rootId,
      source,
      firstExchangeId: first,
      count: 1,
      interim: 31,
      closed: true,
      finalReserve: "",
      final: {
        text: "Past final",
        status: "succeeded",
        submitted: true,
        at: 1000,
        exchangeId: first,
      },
    });
    for (let n = 0; n < 32; n++) {
      const id = `history-${group}-${n}`,
        request = n === 0;
      saved.exchanges.push({
        ...template,
        id,
        operationKey: digest(`past-operation-${id}`),
        signature: digest(`past-signature-${id}`),
        rootId,
        source,
        title: "Past",
        text: "Past",
        kind: request ? "request" : "fyi",
        state: "completed",
        terminalReserve: "",
        delivery: { id: `delivery-${id}`, requestId: `peer:delivery-${id}`, state: "delivered" },
        returning: { id: `return-${id}`, requestId: `peer:return-${id}`, state: "delivered" },
        ...(request
          ? { result: { outcome: "completed", text: "Past", truncated: false, createdAt: 1000 } }
          : {}),
      });
    }
  }
  await f.store.savePeerMessagingState(
    prior,
    JSON.stringify(saved),
    async () => {},
    () => true,
  );
  const bytes = await f.store.getPeerMessagingState(),
    reserved = f.options.links.reserve;
  let reservations = 0;
  f.options.links.reserve = async (...args) => {
    reservations++;
    await reserved(...args);
  };
  await assert.rejects(
    f.current.accept(f.source("A", undefined, randomUUID(), "new-person").token, {
      peerId: pair,
      kind: "request",
      title: "New task",
      text: "Refuse before reserving",
    }),
    /history is full/u,
  );
  assert.equal(reservations, 0);
  assert.equal(await f.store.getPeerMessagingState(), bytes);
  assert.equal((await f.current.exchanges("A")).exchanges.length, 128);
  assert.equal((await f.current.settings("A")).pairs.length, 1);
  assert.equal(f.sent.length, 0);
});

async function finishWithRealFunnel(
  t: test.TestContext,
  f: Awaited<ReturnType<typeof fixture>>,
  mode: "defer" | "quiet" | "suppress" = "defer",
) {
  const { createBotDeliveryFunnel } = await import("../bot-delivery/funnel.js"),
    { createBotDeliveryLog } = await import("../bot-delivery/log.js"),
    dir = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-final-proof-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const channels: string[] = [],
    log = createBotDeliveryLog({ profileDir: () => dir, now: f.options.now });
  let failTelegram = false;
  const ports = {
    log,
    gate: {
      decide: async () =>
        mode === "suppress"
          ? {
              kind: "suppress" as const,
              reason: "daily_limit" as const,
              digestKey: "daily-limit-note",
            }
          : { kind: "defer" as const, until: 2000 },
    },
    now: f.options.now!,
    peerPublication: (bot: string, root: string) => f.current.finalPublication(bot, root),
    peerSettled: (bot: string, root: string) => f.current.settleFinalPublication(bot, root),
    peerPending: (bot: string, root: string) => f.current.retainFinalPublication(bot, root),
    mac: async () => {
      channels.push("mac");
    },
    telegram: async () => {
      if (failTelegram) throw new Error("Temporary Telegram failure");
      channels.push("telegram");
    },
  };
  let funnel = createBotDeliveryFunnel(ports);
  f.options.final = async (input, publication) => {
    await funnel.deliver({
      ...input,
      class: "peer_result",
      dedupeKey: `peer-root:${input.rootId}`,
      requestId: input.rootId,
      body: input.text,
      publication,
    });
  };
  const pair = await f.approve("A", "B");
  async function complete(requestId: string) {
    const source = f.source("A", undefined, randomUUID(), requestId);
    if (mode === "quiet")
      source.token = issueBotPeerSource({
        facts: { ...source.facts, quiet: true },
        signal: new AbortController().signal,
        assertCurrent: async () => {},
      });
    await f.current.accept(source.token, {
      peerId: pair,
      kind: "request",
      title: "Check",
      text: "Verify",
    });
    await f.current.reconcile();
    const b = f.sent.filter((row) => row.startsWith("B:")).slice(-1)[0]!;
    await f.reply("B", b.slice(2), "Verified B");
    await f.current.reconcile();
    const a = f.sent.filter((row) => row.startsWith("A:")).slice(-1)[0]!;
    await f.reply("A", a.slice(2), "Verified final");
    await f.current.reconcile();
    return (await log.list("A"))[0]!;
  }
  return {
    log,
    channels,
    pair,
    complete,
    flush: (at: number) => funnel.flush(at),
    fail(value: boolean) {
      failTelegram = value;
    },
    reopen() {
      f.reopen();
      funnel = createBotDeliveryFunnel({
        ...ports,
        log: createBotDeliveryLog({ profileDir: () => dir, now: f.options.now }),
      });
    },
  };
}
for (const partial of [false, true])
  test(`a ${partial ? "partially sent" : "delayed"} final retains only passive proof after root pruning and settles once after restart`, async (t) => {
    const f = await fixture(t),
      delivery = await finishWithRealFunnel(t, f),
      first = await delivery.complete("first-person");
    assert.equal(first.sentAt, undefined);
    if (partial) {
      delivery.fail(true);
      await delivery.flush(2000);
      assert.deepEqual(delivery.channels, ["mac"]);
    }
    f.advance(86400001);
    await f.current.accept(f.source("A", undefined, randomUUID(), "next-person").token, {
      peerId: delivery.pair,
      kind: "request",
      title: "Next",
      text: "Next work",
    });
    const state = JSON.parse((await f.store.getPeerMessagingState())!);
    assert.equal(
      state.roots.some((row: { id: string }) => row.id === first.requestId),
      false,
    );
    assert.ok(await f.current.finalPublication("A", first.requestId!));
    const proof = state.publications.find(
      (row: { rootId: string }) => row.rootId === first.requestId,
    );
    assert.deepEqual(Object.keys(proof).sort(), ["botId", "incarnation", "rootId"]);
    delivery.fail(false);
    delivery.reopen();
    await delivery.flush(86401001);
    assert.deepEqual(delivery.channels, ["mac", "telegram"]);
    await delivery.flush(86401001);
    assert.equal(delivery.channels.length, 2);
    await f.current.accept(f.source("A", undefined, randomUUID(), "later-person").token, {
      peerId: delivery.pair,
      kind: "request",
      title: "Later",
      text: "Later work",
    });
    assert.equal(
      await f.current.finalPublication("A", first.requestId!),
      undefined,
      "settled passive proofs do not retain history forever",
    );
  });
test("a completed multi-root digest recovers its proof settlement without resending channels", async (t) => {
  const f = await fixture(t),
    delivery = await finishWithRealFunnel(t, f),
    first = await delivery.complete("one-person"),
    second = await delivery.complete("two-person");
  f.advance(86400001);
  await f.current.accept(f.source("A", undefined, randomUUID(), "next-person").token, {
    peerId: delivery.pair,
    kind: "request",
    title: "Next",
    text: "Next",
  });
  delivery.reopen();
  const settle = f.current.settleFinalPublication;
  let acknowledgements = 0;
  f.current.settleFinalPublication = async (...args) => {
    if (++acknowledgements === 2) throw new Error("crash after durable delivery stamps");
    await settle(...args);
  };
  await delivery.flush(86401001);
  assert.deepEqual(delivery.channels, ["mac", "telegram"]);
  f.current.settleFinalPublication = settle;
  await f.current.accept(f.source("A", undefined, randomUUID(), "after-crash-person").token, {
    peerId: delivery.pair,
    kind: "request",
    title: "After crash",
    text: "Prune settled passive proof",
  });
  delivery.reopen();
  await delivery.flush(86401001);
  assert.equal(delivery.channels.length, 2);
  const saved = JSON.parse((await f.store.getPeerMessagingState())!);
  for (const rootId of [first.requestId, second.requestId]) {
    const record = saved.publications.find((row: { rootId: string }) => row.rootId === rootId);
    assert.ok(!record || typeof record.settledAt === "number");
  }
});
test("pruned pending-final proof still refuses a retired or replacement Bot", async (t) => {
  const f = await fixture(t),
    delivery = await finishWithRealFunnel(t, f),
    first = await delivery.complete("old-person");
  f.advance(86400001);
  await f.current.accept(f.source("A", undefined, randomUUID(), "next-person").token, {
    peerId: delivery.pair,
    kind: "request",
    title: "Next",
    text: "Next",
  });
  await f.current.forgetBot("A");
  f.bots.get("A")!.incarnation = "replacement-A";
  delivery.reopen();
  await delivery.flush(86401001);
  assert.deepEqual(delivery.channels, []);
  assert.equal(await f.current.finalPublication("A", first.requestId!), undefined);
});
test("512 pending passive proofs never expire or confer execution and refuse before another root effect", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B"),
    previous = (await f.store.getPeerMessagingState())!,
    saved = JSON.parse(previous);
  saved.publications = Array.from({ length: 512 }, (_, n) => ({
    rootId: `owed-${n}`,
    botId: "A",
    incarnation: "inc-A",
  }));
  await f.store.savePeerMessagingState(
    previous,
    JSON.stringify(saved),
    async () => {},
    () => true,
  );
  f.advance(86400001);
  const reserve = f.options.links.reserve;
  let reservations = 0;
  f.options.links.reserve = async (...args) => {
    reservations++;
    await reserve(...args);
  };
  await assert.rejects(
    f.current.accept(f.source().token, {
      peerId: pair,
      kind: "request",
      title: "New",
      text: "No room",
    }),
    /Pending peer deliveries/u,
  );
  assert.equal(reservations, 0);
  assert.equal(f.sent.length, 0);
  assert.equal((await f.current.exchanges("A")).exchanges.length, 0);
  const guard = await f.current.finalPublication("A", "owed-511");
  assert.ok(guard);
  await guard.assertCurrent();
  assert.equal(JSON.parse((await f.store.getPeerMessagingState())!).publications.length, 512);
  await f.current.settleFinalPublication("A", "owed-0");
  await f.current.accept(f.source("A", undefined, randomUUID(), "new-person").token, {
    peerId: pair,
    kind: "request",
    title: "New",
    text: "One settled slot",
  });
  assert.equal(reservations, 1);
  assert.ok(await f.current.finalPublication("A", "owed-511"));
  assert.equal(await f.current.finalPublication("A", "owed-0"), undefined);
});
test("quiet final proofs settle without channels and prune with completed history", async (t) => {
  const f = await fixture(t),
    delivery = await finishWithRealFunnel(t, f, "quiet"),
    first = await delivery.complete("quiet-person");
  assert.deepEqual(delivery.channels, []);
  f.advance(86400001);
  await f.current.accept(f.source("A", undefined, randomUUID(), "next-person").token, {
    peerId: delivery.pair,
    kind: "request",
    title: "Next",
    text: "Next",
  });
  assert.equal(await f.current.finalPublication("A", first.requestId!), undefined);
  delivery.reopen();
  await delivery.flush(86401001);
  assert.deepEqual(delivery.channels, []);
});

for (const retire of [false, true])
  test(`a suppressed final keeps its owed cap-note proof across pruning and ${retire ? "refuses recreation" : "finishes after restart"}`, async (t) => {
    const f = await fixture(t),
      delivery = await finishWithRealFunnel(t, f, "suppress");
    delivery.fail(true);
    const first = await delivery.complete("capped-person");
    assert.equal(first.suppressed, true);
    assert.deepEqual(delivery.channels, ["mac"]);
    const initial = JSON.parse((await f.store.getPeerMessagingState())!);
    assert.equal(
      initial.publications.find((row: { rootId: string }) => row.rootId === first.requestId)
        .settledAt,
      undefined,
      "the suppressed row does not settle the still-owed Telegram note",
    );
    f.advance(86400001);
    await f.current.accept(f.source("A", undefined, randomUUID(), "after-cap-person").token, {
      peerId: delivery.pair,
      kind: "request",
      title: "Later",
      text: "Prune detailed history",
    });
    assert.equal(
      JSON.parse((await f.store.getPeerMessagingState())!).roots.some(
        (row: { id: string }) => row.id === first.requestId,
      ),
      false,
    );
    assert.ok(await f.current.finalPublication("A", first.requestId!));
    if (retire) {
      await f.current.forgetBot("A");
      f.bots.get("A")!.incarnation = "recreated-A";
    }
    delivery.fail(false);
    delivery.reopen();
    await delivery.flush(86401001);
    assert.deepEqual(delivery.channels, retire ? ["mac"] : ["mac", "telegram"]);
    if (!retire) {
      await delivery.flush(86401001);
      assert.equal(delivery.channels.length, 2);
      const rows = await delivery.log.list("A");
      assert.ok(
        rows
          .filter((row) => row.peerRootIds?.includes(first.requestId!))
          .every((row) => row.peerSettledAt !== undefined),
      );
    }
  });
test("reconcile reports outstanding peer work until the authentic final settles, so the host can park when idle", async (t) => {
  const f = await fixture(t),
    pair = await f.approve("A", "B");
  assert.equal(await f.current.reconcile(), true, "approved pairs with no exchanges owe nothing");
  await f.current.accept(f.source().token, {
    peerId: pair,
    kind: "request",
    title: "Check",
    text: "Verify the release",
  });
  assert.equal(await f.current.reconcile(), false, "an unanswered request keeps the busy cadence");
  await f.reply("B", f.sent[0]!.slice(2), "Verified with evidence");
  assert.equal(await f.current.reconcile(), false, "the return and final are still owed");
  await f.reply("A", f.sent[1]!.slice(2), "The release is verified.");
  await f.current.reconcile();
  assert.equal(await f.current.reconcile(), true);
  assert.equal(f.finals.length, 1);
});
