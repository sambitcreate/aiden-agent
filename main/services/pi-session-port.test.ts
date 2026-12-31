import { InMemorySessionRepo } from "./pi-session-repository-port.js";
import assert from "node:assert/strict";
import test from "node:test";

import { createPiSessionPort } from "./pi-session-port.js";
import { parsePiSessionMigrationReceipt } from "./pi-session-migration.js";

test("current Pi session port preserves journal context and rollback behavior", async () => {
  const native = await new InMemorySessionRepo().create({ id: "port-test" });
  const port = createPiSessionPort(native);
  await port.appendMessage({ role: "user", content: "first", timestamp: 1 });
  const leaf = await port.getLeafId();
  await port.appendMessage({ role: "user", content: "second", timestamp: 2 });
  await port.moveTo(leaf);

  assert.deepEqual(
    (await port.buildContext()).messages.map((message) =>
      "content" in message ? message.content : undefined,
    ),
    ["first"],
  );
  assert.equal((await port.getEntries()).length, 2);
});

test("entry-projector views do not expose a native Pi session", async () => {
  const native = await new InMemorySessionRepo().create({ id: "projector-port-test" });
  const port = createPiSessionPort(native);
  await port.appendCustomEntry("plugin.note.v1", "remember");
  const projected = port.withEntryProjectors({
    "plugin.note.v1": (entry) => [
      { role: "user", content: `Projected: ${String(entry.data)}`, timestamp: 1 },
    ],
  });
  assert.match(JSON.stringify(await projected.buildContext()), /Projected: remember/u);
  assert.equal("getStorage" in projected, false);
  assert.equal(Object.getOwnPropertyNames(projected).includes("session"), false);
  assert.doesNotMatch(JSON.stringify(projected), /projector-port-test/u);
});

test("migration receipt parser accepts metadata and rejects transcript-shaped fields", () => {
  const value = {
    version: 1,
    chatId: "chat-1",
    oldFormat: "pi-session-v3",
    newFormat: "pi-session-v4",
    sourceSha256: "a".repeat(64),
    promotedPath: "/private/new.jsonl",
    backupPath: "/private/old.jsonl.backup",
    counts: { entries: 5, messages: 2, compactions: 1, customEntries: 2, abandonedEntries: 0 },
    validation: "passed",
    createdAt: "2026-08-31T12:00:00.000Z",
  };
  assert.deepEqual(parsePiSessionMigrationReceipt(value), value);
  assert.throws(
    () => parsePiSessionMigrationReceipt({ ...value, transcript: "private" }),
    /Invalid/u,
  );
  assert.throws(
    () =>
      parsePiSessionMigrationReceipt({
        ...value,
        counts: { ...value.counts, entries: 1, messages: 2 },
      }),
    /Invalid/u,
  );
  assert.throws(
    () =>
      parsePiSessionMigrationReceipt({
        ...value,
        counts: { ...value.counts, abandonedEntries: value.counts.entries + 1 },
      }),
    /Invalid/u,
  );
  assert.throws(
    () => parsePiSessionMigrationReceipt({ ...value, newFormat: value.oldFormat }),
    /Invalid/u,
  );
  assert.throws(
    () => parsePiSessionMigrationReceipt({ ...value, backupPath: value.promotedPath }),
    /Invalid/u,
  );
});

for (const source of ["checkpoint", "custom projection"] as const) {
  test(`large ${source} tails preserve summary, order and subsequent messages`, async () => {
    const port = createPiSessionPort(
      await new InMemorySessionRepo().create({ id: `large-${source}` }),
    );
    await port.appendMessage({ role: "user", content: "old history", timestamp: 1 });
    const tail = Array.from({ length: 120_000 }, (_, index) => ({
      role: "user" as const,
      content: `tail ${index}`,
      timestamp: index + 2,
    }));
    await port.appendCompaction({
      id: "checkpoint",
      summary: "durable checkpoint",
      tokensBefore: 500_000,
      retainedTail: source === "checkpoint" ? tail : [],
    });
    if (source === "custom projection") await port.appendCustomEntry("large.projection", null);
    await port.appendMessage({ role: "user", content: "current request", timestamp: 200_000 });
    const view =
      source === "checkpoint" ? port : port.withEntryProjectors({ "large.projection": () => tail });
    const context = await view.buildContext();
    assert.equal(context.messages.length, tail.length + 2);
    const summary = context.messages[0];
    assert.equal(summary?.role === "compactionSummary" && summary.summary, "durable checkpoint");
    for (let index = 0; index < tail.length; index++) {
      const message = context.messages[index + 1];
      assert.equal(message?.role === "user" && message.content, `tail ${index}`);
    }
    const latest = context.messages[context.messages.length - 1];
    assert.equal(latest?.role === "user" && latest.content, "current request");
    assert.equal(tail.length, 120_000);
  });
}

test("appendCustomEntry normalizes JSON values cleanly and rejects non-JSON inputs", async () => {
  const port = createPiSessionPort(
    await new InMemorySessionRepo().create({ id: "json-value-normalization" }),
  );
  await port.appendCustomEntry("custom.normalized", {
    keep: 1,
    drop: undefined,
    fn: () => "ignored",
    nested: { a: "ok", skip: undefined, nonFinite: Number.NaN },
    arr: [1, undefined, () => "x", Symbol("s"), "end"],
    withToJson: {
      toJSON() {
        return { serialized: true, omitted: undefined };
      },
    },
  });

  const entries = await port.getEntries();
  const custom = entries.find((entry) => entry.type === "custom") as { data?: unknown } | undefined;
  assert.deepEqual(custom?.data, {
    keep: 1,
    nested: { a: "ok", nonFinite: null },
    arr: [1, null, null, null, "end"],
    withToJson: { serialized: true },
  });

  const circular: Record<string, unknown> = {};
  circular.self = circular;
  await assert.rejects(() => port.appendCustomEntry("custom.circular", circular));
  await assert.rejects(() => port.appendCustomEntry("custom.bigint", { big: 1n }));
  await assert.rejects(() => port.appendCustomEntry("custom.symbol", Symbol("s")));
  await assert.rejects(() => port.appendCustomEntry("custom.fn", () => {}));
});
