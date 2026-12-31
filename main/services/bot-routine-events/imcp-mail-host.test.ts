import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import os from "node:os";
import test from "node:test";
import { createModelFreeMailFixture } from "./imcp-mail-test-support.js";
import { createImcpMailHost } from "./imcp-mail-host.js";
import type { BotConnectorSourceAdmission } from "./connector-source-admission.js";
import type { McpServer } from "../types.js";
import { readImcpWatch } from "./connector-watch-imcp.js";

test("real protected source admission discovers and reads the exact Mail account without an available default provider", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-free-mail-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const f = await createModelFreeMailFixture(root),
    signal = new AbortController().signal;
  const [binding] = await f.host.discover(f.botId, f.serverId, signal, async () => {});
  assert.ok(binding);
  assert.equal(binding.account, "account-one");
  assert.equal(binding.mailbox, "mailbox-one");
  const read = () =>
    f.host.withPort(f.botId, binding!, signal, (port) =>
      readImcpWatch(
        { kind: "email", account: binding!.account, mailbox: binding!.mailbox, unreadOnly: false },
        port,
        Date.parse("2026-11-03T15:00:00Z"),
        signal,
      ),
    );
  assert.deepEqual(
    (await read()).map((row) => row.title),
    ["Project initial"],
  );
  const held = await f.host.authorize(f.botId, binding!, signal);
  held.release();
  f.mutateSchema();
  await assert.rejects(
    read(),
    /verified read-only|tools or access|source grant|account or access changed/u,
  );
  const before = f.counts().reads;
  f.close();
  await assert.rejects(read());
  assert.equal(f.counts().reads, before);
});

test("Mail host releases a late admission immediately when aborted before admit resolves", async () => {
  let finishAdmit!: (admission: BotConnectorSourceAdmission) => void;
  let admitStarted!: () => void;
  const admitPending = new Promise<void>((resolve) => {
    admitStarted = resolve;
  });
  let releasedObserved!: () => void;
  const releasePromise = new Promise<void>((resolve) => {
    releasedObserved = resolve;
  });
  let releases = 0,
    clients = 0,
    revalidations = 0;
  const host = createImcpMailHost({
    server: async () => ({ id: "preset-imcp" }) as McpServer,
    isPaused: async () => false,
    admit: () => {
      admitStarted();
      return new Promise<BotConnectorSourceAdmission>((resolve) => {
        finishAdmit = resolve;
      });
    },
    assertConnection: async () => {
      throw new Error("late work must stop");
    },
    connection: async () => {
      throw new Error("late work must stop");
    },
    withClient: async () => {
      clients++;
      throw new Error("late work must stop");
    },
  });
  const controller = new AbortController();
  const pending = host.discover("bot", "preset-imcp", controller.signal, async () => {});
  await admitPending;
  controller.abort(new Error("cancelled-during-admit"));
  await assert.rejects(pending, /cancelled-during-admit/u);
  assert.equal(releases, 0);
  finishAdmit({
    signal: new AbortController().signal,
    revalidateBeforeEffect: async () => {
      revalidations++;
    },
    release: () => {
      releases++;
      releasedObserved();
    },
  });
  await releasePromise;
  await Promise.resolve();
  assert.equal(releases, 1);
  assert.equal(revalidations, 0);
  assert.equal(clients, 0);
});
