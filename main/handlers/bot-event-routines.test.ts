import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test, { after } from "node:test";
import { createBotEventRoutineStore } from "../services/bot-routine-events/store.js";
import { createBotUrlWatchAuthority } from "../services/bot-routine-events/url-watch-authority.js";
import { createBotEventRoutineHandlers } from "./bot-event-routines.js";
import { BOT_IPC_GROUP } from "./bot-lazy-groups.js";
import { bindTrustedIpcHandlersForTest } from "./test-support/trusted-ipc.js";

const roots: string[] = [];
after(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
});

function register(link: string | null = "http://mac.local:4567") {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-event-ipc-"));
  roots.push(root);
  let authorityState: string | null = null;
  const authority = createBotUrlWatchAuthority({
    persistence: {
      read: async () => authorityState,
      write: async (previous, next) => {
        if (authorityState !== previous) throw new Error("Concurrent authority write");
        authorityState = next;
      },
    },
  });
  const store = createBotEventRoutineStore({
    profileDir: () => root,
    urlWatchAuthority: authority,
  });
  const handlers = new Map<string, (event: unknown, input: unknown) => unknown>();
  bindTrustedIpcHandlersForTest(
    BOT_IPC_GROUP,
    (channel, handler) => handlers.set(channel, handler as never),
    createBotEventRoutineHandlers({
      store,
      linkFor: async (token) => (link ? `${link}/hooks/bot-routines/${token}` : null),
      changed: () => undefined,
    }),
  );
  return {
    invoke: (channel: string, input: unknown) => Promise.resolve(handlers.get(channel)!({}, input)),
    store,
    authority,
    root,
  };
}

test("creating a link routine returns its link once; listing never shows a token or hash", async () => {
  const h = register();
  const created = (await h.invoke("bots:eventRoutines:create", {
    botId: "bot-a",
    name: "Orders",
    prompt: "Summarize.",
    trigger: { kind: "webhook" },
  })) as { link: string; token: string };
  assert.match(created.link, /^http:\/\/mac\.local:4567\/hooks\/bot-routines\/[A-Za-z0-9_-]{43}$/u);
  const listed = JSON.stringify(await h.invoke("bots:eventRoutines:list", { botId: "bot-a" }));
  assert.ok(!listed.includes(created.token) && !listed.includes("tokenHash"));
});

test("unknown fields and malformed ids are rejected before the store runs", async () => {
  const h = register();
  await assert.rejects(
    h.invoke("bots:eventRoutines:create", {
      botId: "bot-a",
      name: "x",
      prompt: "y",
      trigger: { kind: "webhook" },
      tokenHash: "f".repeat(64),
    }),
  );
  await assert.rejects(h.invoke("bots:eventRoutines:remove", { botId: "bot-a", id: "../x" }));
  assert.deepEqual(await h.store.list("bot-a"), []);
});

test("a watch is created and edited through IPC; its view shows status but never the saved output", async () => {
  const h = register();
  const trigger = {
    kind: "watch",
    source: { type: "url", url: "https://status.example.com/" },
    everyMinutes: 30,
  };
  const created = (await h.invoke("bots:eventRoutines:create", {
    botId: "bot-a",
    name: "Status",
    prompt: "Tell me.",
    trigger,
  })) as {
    routine: { id: string; watch: { failures: number; nextCheckAt?: number } };
    link?: string;
  };
  assert.equal(created.link, undefined, "a watch has no link");
  assert.equal(created.routine.watch.failures, 0);
  assert.equal(typeof created.routine.watch.nextCheckAt, "number");
  await h.store.mutate("bot-a", created.routine.id, (routine) => ({
    next: {
      ...routine,
      watch: {
        ...routine.watch!,
        hash: "a".repeat(64),
        snapshot: "secret page body",
        lastResult: "baseline",
      },
    },
    result: true,
  }));
  assert.equal((await h.store.list("bot-a"))[0]?.watch?.snapshot, "secret page body");
  const edited = (await h.invoke("bots:eventRoutines:update", {
    botId: "bot-a",
    id: created.routine.id,
    trigger: { ...trigger, everyMinutes: 60 },
  })) as { trigger: { everyMinutes: number } };
  assert.equal(edited.trigger.everyMinutes, 60);
  const listed = JSON.stringify(await h.invoke("bots:eventRoutines:list", { botId: "bot-a" }));
  assert.ok(!listed.includes("secret page body") && !listed.includes("a".repeat(64)), listed);
  assert.match(listed, /"lastResult":"baseline"/u);
  await assert.rejects(
    h.invoke("bots:eventRoutines:create", {
      botId: "bot-a",
      name: "x",
      prompt: "y",
      trigger: { ...trigger, everyMinutes: 1 },
    }),
  );
  await assert.rejects(
    h.invoke("bots:eventRoutines:update", {
      botId: "bot-a",
      id: created.routine.id,
      trigger: { kind: "webhook" },
    }),
    "the kind of a routine never changes",
  );
  // The trigger the editor opened with: a save over a source that changed since is refused.
  const stale = { ...trigger, source: { type: "url", url: "https://status.example.com/old" } };
  await assert.rejects(
    h.invoke("bots:eventRoutines:update", {
      botId: "bot-a",
      id: created.routine.id,
      name: "Renamed",
      expectedTrigger: stale,
    }),
    /changed while you were editing/u,
  );
  await assert.rejects(
    h.invoke("bots:eventRoutines:update", {
      botId: "bot-a",
      id: created.routine.id,
      expectedTrigger: { kind: "watch" },
    }),
    "a malformed expected trigger is rejected",
  );
  const renamed = (await h.invoke("bots:eventRoutines:update", {
    botId: "bot-a",
    id: created.routine.id,
    name: "Renamed",
    expectedTrigger: { ...trigger, everyMinutes: 60 },
  })) as { name: string };
  assert.equal(renamed.name, "Renamed");
});

test("IPC create and update strip renderer agentProposed flags while enforcing authenticated URL watch authority", async () => {
  const h = register();
  const created = (await h.invoke("bots:eventRoutines:create", {
    botId: "bot-a",
    name: "Local status",
    prompt: "Report.",
    trigger: {
      kind: "watch",
      source: { type: "url", url: "http://127.0.0.1:8080/health" },
      everyMinutes: 15,
      agentProposed: true,
    },
  })) as { routine: { id: string } };
  const [ownerRoutine] = await h.store.list("bot-a");
  assert.equal(ownerRoutine?.id, created.routine.id);
  assert.equal(
    ownerRoutine?.trigger.kind === "watch" && ownerRoutine.trigger.agentProposed,
    undefined,
    "renderer create cannot forge agentProposed",
  );
  assert.equal(
    await h.authority.isOwnerApproved("bot-a", created.routine.id, "http://127.0.0.1:8080/health"),
    true,
  );

  const proposed = await h.store.create("bot-a", {
    name: "Bot status",
    prompt: "Report.",
    trigger: {
      kind: "watch",
      source: { type: "url", url: "https://status.example.com/" },
      everyMinutes: 15,
    },
    sourceProposalId: "00000000-0000-4000-8000-000000000010",
  });
  assert.equal(
    proposed.routine.trigger.kind === "watch" && proposed.routine.trigger.agentProposed,
    true,
  );
  assert.equal(
    await h.authority.isOwnerApproved("bot-a", proposed.routine.id, "https://status.example.com/"),
    false,
  );

  // Renderer passing `agentProposed: false` is rejected outright.
  await assert.rejects(
    h.invoke("bots:eventRoutines:update", {
      botId: "bot-a",
      id: proposed.routine.id,
      trigger: {
        kind: "watch",
        source: { type: "url", url: "https://status.example.com/" },
        everyMinutes: 30,
        agentProposed: false,
      },
    }),
  );

  // Editing cadence without changing `source` preserves `agentProposed: true` and does not approve the URL.
  await h.invoke("bots:eventRoutines:update", {
    botId: "bot-a",
    id: proposed.routine.id,
    trigger: {
      kind: "watch",
      source: { type: "url", url: "https://status.example.com/" },
      everyMinutes: 30,
    },
  });
  const unchangedSource = (await h.store.list("bot-a")).find(
    (item) => item.id === proposed.routine.id,
  );
  assert.equal(
    unchangedSource?.trigger.kind === "watch" && unchangedSource.trigger.agentProposed,
    true,
  );
  assert.equal(
    await h.authority.isOwnerApproved("bot-a", proposed.routine.id, "https://status.example.com/"),
    false,
  );

  // Changing `trigger.source` in the Bot profile clears `agentProposed`, records the new URL in
  // authenticated authority while keeping `sourceProposalId`, and survives reload.
  await h.invoke("bots:eventRoutines:update", {
    botId: "bot-a",
    id: proposed.routine.id,
    trigger: {
      kind: "watch",
      source: { type: "url", url: "http://127.0.0.1:8080/status" },
      everyMinutes: 30,
    },
  });
  const freshStore = createBotEventRoutineStore({
    profileDir: () => h.root,
    urlWatchAuthority: h.authority,
  });
  const replacedSource = (await freshStore.list("bot-a")).find(
    (item) => item.id === proposed.routine.id,
  );
  assert.equal(
    replacedSource?.trigger.kind === "watch" && replacedSource.trigger.agentProposed,
    undefined,
  );
  assert.equal(replacedSource?.sourceProposalId, "00000000-0000-4000-8000-000000000010");
  assert.equal(
    await h.authority.isOwnerApproved("bot-a", proposed.routine.id, "http://127.0.0.1:8080/status"),
    true,
  );
});

test("IPC update allows explicit owner reapproval of an unchanged URL watch while rejecting invalid approveOwnerUrl inputs", async () => {
  const h = register();
  const legacyId = "00000000-0000-4000-8000-000000000077";
  const legacyUrl = "http://127.0.0.1:8080/health";
  const botFile = path.join(h.root, "bots", "bot-a", "event-routines.json");
  mkdirSync(path.dirname(botFile), { recursive: true });
  writeFileSync(
    botFile,
    JSON.stringify([
      {
        id: legacyId,
        botId: "bot-a",
        name: "Local health",
        prompt: "Report.",
        trigger: { kind: "watch", source: { type: "url", url: legacyUrl }, everyMinutes: 15 },
        enabled: true,
        createdAt: 1000,
        updatedAt: 1000,
        seenEventIds: [],
        watch: { failures: 0, nextCheckAt: 1000 },
      },
    ]),
  );

  // Fails closed on initial post-upgrade list.
  const [initial] = (await h.invoke("bots:eventRoutines:list", { botId: "bot-a" })) as Array<{
    id: string;
    trigger: { kind: string; agentProposed?: boolean };
  }>;
  assert.equal(initial?.id, legacyId);
  assert.equal(initial?.trigger.agentProposed, true);
  assert.equal(await h.authority.isOwnerApproved("bot-a", legacyId, legacyUrl), false);

  // Reject malformed `approveOwnerUrl` shapes or missing/non-URL triggers.
  await assert.rejects(
    h.invoke("bots:eventRoutines:update", { botId: "bot-a", id: legacyId, approveOwnerUrl: true }),
  );
  await assert.rejects(
    h.invoke("bots:eventRoutines:update", {
      botId: "bot-a",
      id: legacyId,
      trigger: { kind: "watch", source: { type: "url", url: legacyUrl }, everyMinutes: 15 },
      approveOwnerUrl: false,
    }),
  );
  await assert.rejects(
    h.invoke("bots:eventRoutines:update", {
      botId: "bot-a",
      id: legacyId,
      trigger: { kind: "watch", source: { type: "script", script: "check.sh" }, everyMinutes: 15 },
      approveOwnerUrl: true,
    }),
  );

  // Ordinary cadence edit does not grant authority.
  const afterCadence = (await h.invoke("bots:eventRoutines:update", {
    botId: "bot-a",
    id: legacyId,
    trigger: { kind: "watch", source: { type: "url", url: legacyUrl }, everyMinutes: 30 },
  })) as { trigger: { agentProposed?: boolean } };
  assert.equal(afterCadence.trigger.agentProposed, true);
  assert.equal(await h.authority.isOwnerApproved("bot-a", legacyId, legacyUrl), false);

  // Explicit owner reapproval authorizes the unchanged exact URL and survives reload.
  const reapproved = (await h.invoke("bots:eventRoutines:update", {
    botId: "bot-a",
    id: legacyId,
    trigger: { kind: "watch", source: { type: "url", url: legacyUrl }, everyMinutes: 30 },
    approveOwnerUrl: true,
  })) as { trigger: { agentProposed?: boolean } };
  assert.equal(reapproved.trigger.agentProposed, undefined);
  assert.equal(await h.authority.isOwnerApproved("bot-a", legacyId, legacyUrl), true);

  const freshStore = createBotEventRoutineStore({
    profileDir: () => h.root,
    urlWatchAuthority: h.authority,
  });
  const [reloaded] = await freshStore.list("bot-a");
  assert.equal(reloaded?.trigger.kind === "watch" && reloaded.trigger.agentProposed, undefined);
});
