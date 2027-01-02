import assert from "node:assert/strict";
import test from "node:test";
import { PeerHostRegistry, type StoredPeerHost, type PeerClient } from "./peer-host-registry.js";
import { EncryptedPeerHostStorage, type PeerEncryptedDocument } from "./peer-host-storage.js";
import { PeerTransportError, peerRequestUrl } from "./peer-transport.js";
import { hostResourceKey } from "../../renderer/shared/peer-host.js";

const trust = {
  endpoint: "https://server.example/api/aiden/v1",
  serverSpkiSha256: `sha256/${Buffer.alloc(32).toString("base64")}`,
};
function saved(id = "host_a"): StoredPeerHost {
  return {
    ...trust,
    id,
    name: "Same name",
    deviceId: "device_a",
    credential: "a".repeat(43),
    enabled: true,
    capabilities: ["chat:read"],
    features: [],
  };
}
function registry(
  hosts: StoredPeerHost[],
  client: PeerClient,
  save = async (_next: StoredPeerHost[]) => {},
) {
  return new PeerHostRegistry({
    storage: { load: async () => hosts, save },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: (trust) => ({
      json: (input) =>
        input.path === "/server"
          ? Promise.resolve({
              protocolVersion: 1,
              instanceId: (trust as StoredPeerHost).id,
              capabilities: ["chat:read"],
              features: [],
            })
          : client.json(input),
      events: (input, onFrame) => client.events(input, onFrame),
    }),
  });
}

test("host identities do not collide and routes cannot escape the fixed API", () => {
  assert.notEqual(
    hostResourceKey({ hostId: "a", resourceId: "same" }),
    hostResourceKey({ hostId: "b", resourceId: "same" }),
  );
  for (const path of [
    "//evil.example",
    "/../../settings",
    "/%2e%2e/secret",
    "/\\evil",
    "/chats#fragment",
  ]) {
    assert.throws(() => peerRequestUrl(trust.endpoint, path));
  }
  assert.equal(
    peerRequestUrl(trust.endpoint, "/chats?cursor=abc").origin,
    "https://server.example",
  );
});

test("disabled peers make no requests; views contain no trust or credential data", async () => {
  let calls = 0;
  const store = registry([{ ...saved(), enabled: false }], {
    json: async () => {
      calls++;
    },
    events: async () => {},
  });
  await assert.rejects(store.request("host_a", { path: "/chats" }));
  assert.equal(calls, 0);
  const [view] = await store.list();
  assert.deepEqual(
    Object.keys(view!).sort(),
    [
      "id",
      "name",
      "enabled",
      "state",
      "features",
      "capabilities",
      "routes",
      "hasSuppressedRoutes",
    ].sort(),
  );
});

test("restored peers verify installation identity before any operation", async () => {
  const paths: string[] = [];
  const store = new PeerHostRegistry({
    storage: { load: async () => [saved()], save: async () => {} },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: async (input) => {
        paths.push(input.path);
        return {
          protocolVersion: 1,
          instanceId: "replacement",
          capabilities: [],
        };
      },
      events: async () => {
        throw new Error("Unexpected event request");
      },
    }),
  });
  await assert.rejects(
    store.request("host_a", { method: "POST", path: "/chats", body: {} }),
    /identity changed/,
  );
  assert.deepEqual(paths, ["/server"]);
  assert.equal((await store.list())[0]?.state, "unavailable");
});

test("shutdown during initial storage load prevents network admission", async () => {
  let release!: () => void;
  let started!: () => void;
  const loading = new Promise<void>((resolve) => {
    started = resolve;
  });
  const pending = new Promise<void>((resolve) => {
    release = resolve;
  });
  let calls = 0;
  const store = new PeerHostRegistry({
    storage: {
      load: async () => {
        started();
        await pending;
        return [saved()];
      },
      save: async () => {},
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: async () => {
        calls++;
        return {};
      },
      events: async () => {
        calls++;
      },
    }),
  });
  const request = store.request("host_a", {
    method: "POST",
    path: "/chats",
    body: {},
  });
  const rejected = assert.rejects(request, /closed/);
  await loading;
  store.close();
  release();
  await rejected;
  assert.equal(calls, 0);
});

test("concurrent identity checks retain independent cancellation", async () => {
  const checks: Array<() => void> = [];
  const store = new PeerHostRegistry({
    storage: { load: async () => [saved()], save: async () => {} },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: (input) =>
        input.path === "/server"
          ? new Promise((resolve, reject) => {
              input.signal?.addEventListener("abort", () => reject(new Error("aborted")), {
                once: true,
              });
              checks.push(() =>
                resolve({
                  protocolVersion: 1,
                  instanceId: "host_a",
                  capabilities: [],
                }),
              );
            })
          : Promise.resolve({ ok: true }),
      events: async () => {},
    }),
  });
  const controller = new AbortController();
  const first = store.request("host_a", {
    path: "/chats",
    signal: controller.signal,
  });
  const rejected = assert.rejects(first, /aborted/);
  const second = store.request("host_a", { path: "/chats" });
  for (let i = 0; checks.length < 2 && i < 50; i++)
    await new Promise((resolve) => setImmediate(resolve));
  assert.equal(checks.length, 2);
  controller.abort();
  checks[1]!();
  await rejected;
  assert.deepEqual(await second, { ok: true });
});

test("disabling one peer cancels and fences only that peer's late responses", async () => {
  let release!: () => void;
  const pending = new Promise<void>((resolve) => {
    release = resolve;
  });
  const store = registry([saved(), saved("host_b")], {
    json: async () => {
      await pending;
      return { ok: true };
    },
    events: async () => {},
  });
  const a = store.request("host_a", { path: "/chats" });
  const rejection = assert.rejects(a, /superseded/);
  const b = store.request("host_b", { path: "/chats" });
  await store.setEnabled("host_a", false);
  release();
  await rejection;
  assert.deepEqual(await b, { ok: true });
});

test("failed persistence leaves peer enabled and credentials are never published before storage", async () => {
  const store = registry(
    [saved()],
    { json: async () => ({}), events: async () => {} },
    async () => {
      throw new Error("disk full");
    },
  );
  await assert.rejects(store.setEnabled("host_a", false), /disk full/);
  assert.equal((await store.list())[0]!.enabled, true);
});

test("paired-host encrypted store rejects unavailable encryption and corrupt data", async () => {
  let document: PeerEncryptedDocument = { version: 1, ciphertext: null };
  let available = true;
  const store = new EncryptedPeerHostStorage(
    {
      load: async () => document,
      save: async (next) => {
        document = next;
      },
    },
    {
      isEncryptionAvailable: () => available,
      encryptString: (text) => Buffer.from(Buffer.from(text).map((byte) => byte ^ 0x55)),
      decryptString: (bytes) =>
        Buffer.from(Buffer.from(bytes).map((byte) => byte ^ 0x55)).toString(),
    },
  );
  await store.save([saved()]);
  assert.ok(!JSON.stringify(document).includes(saved().credential));
  assert.deepEqual(await store.load(), [saved()]);
  available = false;
  await assert.rejects(store.save([]), /secure storage/);
  await assert.rejects(store.load(), /secure storage/);
  available = true;
  document = { version: 1, ciphertext: "AAAA" };
  await assert.rejects(store.load());
});

test("pairing into a fresh store that cannot encrypt fails before the host issues a credential", async () => {
  const sent: string[] = [];
  const store = new PeerHostRegistry({
    // A first pairing on a machine whose secure storage is locked or absent.
    storage: new EncryptedPeerHostStorage(
      {
        load: async () => ({ version: 1, ciphertext: null }),
        save: async () => assert.fail("nothing may reach disk"),
      },
      {
        isEncryptionAvailable: () => false,
        encryptString: (text) => Buffer.from(text),
        decryptString: (bytes) => Buffer.from(bytes).toString(),
      },
    ),
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: async (input) => {
        sent.push(input.path);
        throw new Error("no host request may be sent");
      },
      events: async () => {},
    }),
    bootstrap: () => ({
      observedSpki: undefined,
      json: async (input) => {
        sent.push(input.path);
        throw new Error("no host request may be sent");
      },
    }),
  });
  await assert.rejects(
    store.pair({
      ...trust,
      instanceId: "other",
      secret: "b".repeat(43),
      expiresAt: new Date(Date.now() + 10000).toISOString(),
    }),
    /Unlock secure storage/,
  );
  await assert.rejects(
    store.pairWithRequest(
      { instanceId: "other", endpoint: trust.endpoint, route: "tailscale" },
      () => assert.fail("no match code"),
    ),
    /Unlock secure storage/,
  );
  assert.deepEqual(sent, []);
  assert.deepEqual(await store.list(), []);
});

test("pairing rejects self before network and authenticates identity before publishing", async () => {
  let calls = 0;
  const store = registry([], {
    json: async () => {
      calls++;
      return {};
    },
    events: async () => {},
  });
  await assert.rejects(
    store.pair({
      ...trust,
      instanceId: "self",
      secret: "b".repeat(43),
      expiresAt: new Date(Date.now() + 10000).toISOString(),
    }),
    /current Aiden/,
  );
  assert.equal(calls, 0);
  await assert.rejects(
    store.pair({
      ...trust,
      instanceId: "other",
      secret: "b".repeat(43),
      expiresAt: new Date(Date.now() + 10000).toISOString(),
    }),
    /identity/,
  );
  assert.deepEqual(await store.list(), []);
});

test("a stalled pairing does not delay disconnecting another host, and cancellation fences persistence", async () => {
  let release!: (value: unknown) => void;
  let entered!: () => void;
  const started = new Promise<void>((resolve) => {
    entered = resolve;
  });
  const network = new Promise<unknown>((resolve) => {
    release = resolve;
  });
  let writes = 0;
  const store = registry(
    [saved()],
    {
      json: async () => {
        entered();
        return network;
      },
      events: async () => {},
    },
    async () => {
      writes++;
    },
  );
  const controller = new AbortController();
  const pairing = store.pair(
    {
      ...trust,
      instanceId: "host_b",
      secret: "b".repeat(43),
      expiresAt: new Date(Date.now() + 10000).toISOString(),
    },
    controller.signal,
  );
  const rejected = assert.rejects(pairing, /cancelled/);
  await started;
  await store.setEnabled("host_a", false);
  assert.equal((await store.list())[0]!.enabled, false);
  controller.abort();
  release({});
  await rejected;
  assert.equal(writes, 1);
  assert.equal((await store.list()).length, 1);
});

test("shutdown rejects future operations and cancels pending pairing", async () => {
  let release!: (value: unknown) => void;
  let entered!: () => void;
  const started = new Promise<void>((resolve) => {
    entered = resolve;
  });
  const network = new Promise<unknown>((resolve) => {
    release = resolve;
  });
  const store = registry([], {
    json: async () => {
      entered();
      return network;
    },
    events: async () => {},
  });
  const pairing = store.pair({
    ...trust,
    instanceId: "other",
    secret: "b".repeat(43),
    expiresAt: new Date(Date.now() + 10000).toISOString(),
  });
  const rejected = assert.rejects(pairing, /cancelled/);
  await started;
  store.close();
  release({});
  await rejected;
  await assert.rejects(store.list(), /closed/);
});

test("an answered client error keeps the peer connected; auth and transport failures do not", async () => {
  let failure: Error = new PeerTransportError("request_failed", 404);
  const store = registry([saved()], {
    json: async () => {
      throw failure;
    },
    events: async () => {
      throw new Error("Unexpected event request");
    },
  });
  await assert.rejects(
    store.request("host_a", { method: "GET", path: "/simulators" }),
    PeerTransportError,
  );
  assert.equal((await store.list())[0]?.state, "connected");
  failure = new PeerTransportError("authentication_required", 403);
  await assert.rejects(
    store.request("host_a", { method: "GET", path: "/simulators" }),
    PeerTransportError,
  );
  assert.equal((await store.list())[0]?.state, "unavailable");
  failure = new PeerTransportError("unavailable");
  await assert.rejects(
    store.request("host_a", { method: "GET", path: "/simulators" }),
    PeerTransportError,
  );
  assert.equal((await store.list())[0]?.state, "unavailable");
});

test("relay targets exist only for enabled hosts and carry pinned trust", async () => {
  const unused: PeerClient = {
    json: async () => {
      throw new Error("Unexpected request");
    },
    events: async () => {
      throw new Error("Unexpected event request");
    },
  };
  const store = registry([saved(), { ...saved("host_b"), enabled: false }], unused);
  assert.deepEqual(await store.relayTarget("host_a"), {
    trust: { endpoint: trust.endpoint, serverSpkiSha256: trust.serverSpkiSha256 },
    credential: "a".repeat(43),
  });
  assert.equal(await store.relayTarget("host_b"), null);
  assert.equal(await store.relayTarget("missing"), null);
});

function scripted(
  server: Record<string, unknown>,
  respond: (input: { method?: string; path: string; body?: unknown }) => unknown,
) {
  const requests: { method: string; path: string; body?: unknown }[] = [];
  let hosts = [saved()];
  const store = new PeerHostRegistry({
    storage: {
      load: async () => hosts,
      save: async (next) => {
        hosts = next;
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: async (input) => {
        requests.push({
          method: input.method ?? "GET",
          path: input.path,
          ...(input.body === undefined ? {} : { body: input.body }),
        });
        if (input.path === "/server")
          return { protocolVersion: 1, instanceId: "host_a", ...server };
        return respond(input);
      },
      events: async () => ({ reason: "eof" as const }),
    }),
  });
  return { store, requests, stored: () => hosts };
}

test("verification persists refreshed grants and negotiates advertised host grants once", async () => {
  const { store, requests, stored } = scripted(
    {
      capabilities: ["chat:read"],
      features: ["host-events-v1", "run-streams-v1", "chat-tasks-v1"],
      // The host knows tasks but does not advertise the grant to this device.
      serverCapabilities: ["chat:read", "host:events", "runs:observe"],
    },
    (input) =>
      input.path === "/device/capabilities"
        ? { capabilities: ["chat:read", "host:events", "runs:observe"] }
        : { ok: true },
  );
  let changes = 0;
  store.onChanged(() => changes++);
  await store.request("host_a", { path: "/chats" });
  assert.deepEqual(
    requests.filter((request) => request.path === "/device/capabilities"),
    [
      {
        method: "POST",
        path: "/device/capabilities",
        body: { accepts: ["host:events", "runs:observe"] },
      },
    ],
  );
  assert.deepEqual(stored()[0]!.capabilities, ["chat:read", "host:events", "runs:observe"]);
  assert.deepEqual(stored()[0]!.features, ["host-events-v1", "run-streams-v1", "chat-tasks-v1"]);
  assert.ok(changes > 0);
  assert.ok((await store.list())[0]!.capabilities.includes("runs:observe"));
  // A reconnect in the same session re-verifies but never re-negotiates.
  await store.connect("host_a");
  assert.equal(requests.filter((request) => request.path === "/device/capabilities").length, 1);
  assert.equal(requests.filter((request) => request.path === "/server").length, 2);
});

test("a Mac opts into a host's Bot activity frames only when the host serves them", async () => {
  const negotiated = async (features: string[]) => {
    const { store, requests } = scripted(
      {
        capabilities: ["chat:read", "bot:read", "bot:write"],
        features,
        serverCapabilities: ["chat:read", "bot:read", "bot:write", "bot:activity"],
      },
      (input) =>
        input.path === "/device/capabilities"
          ? { capabilities: ["chat:read", "bot:read", "bot:write", "bot:activity"] }
          : { ok: true },
    );
    await store.request("host_a", { path: "/bots" });
    return requests
      .filter((request) => request.path === "/device/capabilities")
      .map((request) => request.body);
  };
  assert.deepEqual(await negotiated(["bot-durable-session-v1", "bot-activity-v1"]), [
    { accepts: ["bot:activity"] },
  ]);
  assert.deepEqual(await negotiated(["bot-durable-session-v1"]), []);
});

test("a Mac batches advertised Bot and raw-attachment opt-ins into one call and falls back per grant on refusal", async () => {
  const negotiate = async (
    serverCapabilities: string[] | undefined,
    refuse: (accepts: string[]) => boolean = () => false,
  ) => {
    const held = new Set(["chat:read", "bot:read", "bot:write"]);
    const { store, requests, stored } = scripted(
      {
        capabilities: [...held],
        features: ["bot-durable-session-v1", "bot-activity-v1"],
        ...(serverCapabilities ? { serverCapabilities } : {}),
      },
      (input) => {
        if (input.path !== "/device/capabilities") return { ok: true };
        const accepts = (input.body as { accepts: string[] }).accepts;
        // A host that does not know a name refuses the whole request.
        if (refuse(accepts)) throw new PeerTransportError("request_failed", 400);
        for (const grant of accepts) held.add(grant);
        return { capabilities: [...held] };
      },
    );
    await store.request("host_a", { path: "/bots" });
    return {
      bodies: requests
        .filter((request) => request.path === "/device/capabilities")
        .map((request) => request.body),
      grants: stored()[0]!.capabilities,
    };
  };
  const lists = ["chat:read", "bot:read", "bot:write", "bot:activity", "bot:handoffs"];
  const both = await negotiate(lists);
  assert.deepEqual(both.bodies, [{ accepts: ["bot:activity", "bot:handoffs"] }]);
  assert.ok(both.grants.includes("bot:activity") && both.grants.includes("bot:handoffs"));

  // A refused hand-off request falls back to batch + per-grant probing and costs none of the other grants.
  const refused = await negotiate(lists, (accepts) => accepts.includes("bot:handoffs"));
  assert.deepEqual(refused.bodies, [
    { accepts: ["bot:activity", "bot:handoffs"] },
    { accepts: ["bot:activity"] },
    { accepts: ["bot:handoffs"] },
  ]);
  assert.ok(refused.grants.includes("bot:activity"));
  assert.equal(refused.grants.includes("bot:handoffs"), false);

  // Hand-offs have no feature token: a host that does not list them, or lists nothing, is never asked.
  assert.deepEqual(
    (await negotiate(["chat:read", "bot:read", "bot:write", "bot:activity"])).bodies,
    [{ accepts: ["bot:activity"] }],
  );
  assert.deepEqual((await negotiate(undefined)).bodies, [{ accepts: ["bot:activity"] }]);
  // With nothing else to ask for, the hand-off call still goes alone.
  assert.deepEqual(
    (await negotiate(["chat:read", "bot:read", "bot:write", "bot:handoffs"])).bodies,
    [{ accepts: ["bot:handoffs"] }],
  );

  // Revision 40: a host that also lists bot:handoff-notes receives all advertised grants in one call.
  const notes = await negotiate([...lists, "bot:handoff-notes"]);
  assert.deepEqual(notes.bodies, [
    { accepts: ["bot:activity", "bot:handoffs", "bot:handoff-notes"] },
  ]);
  assert.ok(notes.grants.includes("bot:handoff-notes"));

  // Revision 45: a host that lists bot:images is batched with the other advertised grants.
  const images = await negotiate([...lists, "bot:images"]);
  assert.deepEqual(images.bodies, [{ accepts: ["bot:activity", "bot:handoffs", "bot:images"] }]);
  assert.ok(images.grants.includes("bot:images"));

  // The cards a Bot waits on or offers: batched first, falling back per grant so refusing one still grants the others.
  const cards = await negotiate(
    [...lists, "bot:cards", "bot:access-requests", "bot:plans"],
    (accepts) => accepts.includes("bot:access-requests"),
  );
  assert.deepEqual(cards.bodies, [
    {
      accepts: ["bot:activity", "bot:handoffs", "bot:cards", "bot:access-requests", "bot:plans"],
    },
    { accepts: ["bot:activity"] },
    { accepts: ["bot:handoffs"] },
    { accepts: ["bot:cards"] },
    { accepts: ["bot:access-requests"] },
    { accepts: ["bot:plans"] },
  ]);
  assert.ok(cards.grants.includes("bot:cards") && cards.grants.includes("bot:plans"));
  assert.equal(cards.grants.includes("bot:access-requests"), false);

  // Revision 50: attachments:raw has no feature token at all; a host that lists it gets it in the batch, and one omitting serverCapabilities is never asked.
  const raw = await negotiate([...lists, "attachments:raw"]);
  assert.deepEqual(raw.bodies, [{ accepts: ["bot:activity", "bot:handoffs", "attachments:raw"] }]);
  assert.ok(raw.grants.includes("attachments:raw"));
  assert.deepEqual(
    (await negotiate(undefined)).bodies.some((body) =>
      JSON.stringify(body).includes("attachments:raw"),
    ),
    false,
  );
});

test("a lost opt-in answer is asked again on the next reconnect; a refusal is not", async () => {
  const attempts = async (failure: PeerTransportError) => {
    let calls = 0;
    const { store, requests } = scripted(
      {
        capabilities: ["chat:read", "bot:read", "bot:write"],
        features: ["bot-durable-session-v1", "bot-activity-v1"],
        serverCapabilities: ["chat:read", "bot:read", "bot:write", "bot:activity"],
      },
      (input) => {
        if (input.path !== "/device/capabilities") return { ok: true };
        calls += 1;
        if (calls === 1) throw failure;
        return { capabilities: ["chat:read", "bot:read", "bot:write", "bot:activity"] };
      },
    );
    await store.request("host_a", { path: "/bots" });
    await store.connect("host_a");
    return {
      asked: requests.filter((request) => request.path === "/device/capabilities").length,
      granted: (await store.list())[0]!.capabilities.includes("bot:activity"),
    };
  };
  assert.deepEqual(await attempts(new PeerTransportError("unavailable")), {
    asked: 2,
    granted: true,
  });
  assert.deepEqual(await attempts(new PeerTransportError("request_failed", 403)), {
    asked: 1,
    granted: false,
  });

  // A credential the host no longer takes is neither: the call fails the way any other call would.
  let calls = 0;
  const { store, requests } = scripted(
    {
      capabilities: ["chat:read", "bot:read", "bot:write"],
      features: ["bot-durable-session-v1", "bot-activity-v1"],
      serverCapabilities: ["chat:read", "bot:read", "bot:write", "bot:activity"],
    },
    (input) => {
      if (input.path !== "/device/capabilities") return { ok: true };
      calls += 1;
      if (calls === 1) throw new PeerTransportError("authentication_required", 401);
      return { capabilities: ["chat:read", "bot:read", "bot:write", "bot:activity"] };
    },
  );
  await assert.rejects(
    store.request("host_a", { path: "/bots" }),
    (error: unknown) =>
      error instanceof PeerTransportError && error.code === "authentication_required",
  );
  assert.equal(
    requests.some((request) => request.path === "/bots"),
    false,
    "nothing is sent on a refused credential",
  );
  await store.connect("host_a");
  assert.equal(
    requests.filter((request) => request.path === "/device/capabilities").length,
    2,
    "the next connection asks again",
  );
  assert.ok((await store.list())[0]!.capabilities.includes("bot:activity"));
});

test("a malformed route hint is ignored instead of failing the connection", async () => {
  const { store } = scripted(
    {
      capabilities: ["chat:read"],
      features: ["peer-routes-v1"],
      peerRoutes: [{ endpoint: "not a url" }],
    },
    () => ({ ok: true }),
  );
  assert.deepEqual(await store.request("host_a", { path: "/chats" }), { ok: true });
  assert.equal((await store.list())[0]?.state, "connected");
  // The wake-time identity probe reads the same hint and must not fail on it either.
  await store.probe("host_a");
  assert.equal((await store.list())[0]?.state, "connected");
});

test("an older host without negotiation keeps its grants and still serves requests", async () => {
  const { store, stored } = scripted(
    { capabilities: ["chat:read"], features: ["host-events-v1"] },
    (input) => {
      if (input.path === "/device/capabilities")
        throw new PeerTransportError("request_failed", 404);
      return { ok: true };
    },
  );
  assert.deepEqual(await store.request("host_a", { path: "/chats" }), { ok: true });
  assert.deepEqual(stored()[0]!.capabilities, ["chat:read"]);
  assert.equal((await store.list())[0]?.state, "connected");
});

test("identity and protocol mismatches surface as typed blocking failures", async () => {
  for (const [server, code] of [
    [{ protocolVersion: 1, instanceId: "replacement", capabilities: [] }, "identity_changed"],
    [{ protocolVersion: 2, instanceId: "host_a", capabilities: [] }, "unsupported_protocol"],
  ] as const) {
    const store = new PeerHostRegistry({
      storage: { load: async () => [saved()], save: async () => {} },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async () => server,
        events: async () => {},
      }),
    });
    await assert.rejects(
      store.connect("host_a"),
      (error: unknown) => error instanceof PeerTransportError && error.code === code,
    );
  }
});

test("streams have their own budget so live runs cannot starve unary operations", async () => {
  const held: (() => void)[] = [];
  const store = new PeerHostRegistry({
    storage: { load: async () => [saved()], save: async () => {} },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: async (input) =>
        input.path === "/server"
          ? { protocolVersion: 1, instanceId: "host_a", capabilities: ["chat:read"] }
          : new Promise((resolve) => held.push(() => resolve({ ok: true }))),
      events: () => new Promise((resolve) => held.push(() => resolve({ reason: "eof" }))),
    }),
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 10));
  const stream = () =>
    store.request("host_a", { path: "/host/events" }, () => {}, { partition: "stream" });
  const streams = Array.from({ length: 17 }, stream);
  await settle();
  await assert.rejects(stream(), /Too many pending/);
  const unary = Array.from({ length: 8 }, () => store.request("host_a", { path: "/chats" }));
  await settle();
  await assert.rejects(store.request("host_a", { path: "/chats" }), /Too many pending/);
  for (const release of held.splice(0)) release();
  assert.deepEqual(await Promise.all(streams), Array(17).fill({ reason: "eof" }));
  assert.deepEqual(await Promise.all(unary), Array(8).fill({ ok: true }));
});

test("authenticated routes bootstrap LAN trust, fail over, suppress removal and restore preference", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const { peerRoute } = await import("./peer-routes.js");
  const fixture = await startPeerTestHost({ lanHostname: "route-fixture.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
    addresses: ["192.168.1.50"],
  };
  const tailnet = {
    endpoint: "https://route-fixture.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  let now = 100_000;
  let stored: StoredPeerHost[] = [{ ...saved(), ...tailnet }];
  let failedLan: "unavailable" | "identity_changed" | "authentication_required" | undefined;
  let advertised = [lan, tailnet];
  const traffic: { endpoint: string; path: string; credential?: string }[] = [];
  const store = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(stored),
      save: async (next) => {
        stored = structuredClone(next);
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    now: () => now,
    client: (routeTrust) => ({
      json: async (request) => {
        traffic.push({
          endpoint: routeTrust.endpoint,
          path: request.path,
          credential: request.credential,
        });
        if (routeTrust.endpoint === lan.endpoint) {
          assert.equal(
            routeTrust.caCertificateDerBase64,
            fixture.caDerBase64,
            "LAN must carry the CA delivered by the authenticated host",
          );
          if (failedLan) throw new PeerTransportError(failedLan);
        }
        if (request.path === "/server")
          return {
            protocolVersion: 1,
            instanceId: "host_a",
            capabilities: ["chat:read"],
            features: ["peer-routes-v1"],
            peerRoutes: advertised,
          };
        return { reached: routeTrust.endpoint };
      },
      events: async () => {},
    }),
  });
  try {
    assert.equal((await store.connect("host_a")).activeRouteKind, "tailscale");
    assert.equal(
      stored[0]!.routes?.find((route) => route.kind === "lan")?.caCertificateDerBase64,
      fixture.caDerBase64,
    );
    assert.equal(
      await store.preferReachableRoute("host_a"),
      false,
      "preference cooldown prevents flapping",
    );
    now += 30_000;
    const aborted = new AbortController();
    aborted.abort();
    const trafficBeforeAbort = traffic.length;
    assert.equal(await store.preferReachableRoute("host_a", aborted.signal), false);
    assert.equal(traffic.length, trafficBeforeAbort, "an aborted probe sends no request");
    assert.equal(
      store.routePolicy.nextCheckDelayMs("host_a", now),
      60_000,
      "an aborted probe does not count as a LAN failure",
    );
    assert.equal(await store.preferReachableRoute("host_a"), true);
    assert.equal((await store.connect("host_a")).activeRouteKind, "lan");
    assert.deepEqual(await store.request("host_a", { path: "/chats" }), { reached: lan.endpoint });
    failedLan = "unavailable";
    assert.equal(
      (await store.connect("host_a")).activeRouteKind,
      "tailscale",
      "dead active route bypasses preference cooldown",
    );
    failedLan = "identity_changed";
    assert.equal(
      (await store.connect("host_a")).activeRouteKind,
      "tailscale",
      "a bad learned route cannot block a trusted fallback",
    );
    failedLan = "authentication_required";
    const before = traffic.length;
    await assert.rejects(
      store.connect("host_a"),
      (error: unknown) =>
        error instanceof PeerTransportError && error.code === "authentication_required",
    );
    assert.equal(
      traffic.slice(before).some((request) => request.endpoint === tailnet.endpoint),
      false,
      "revocation must stop all route attempts",
    );
    failedLan = undefined;
    const routeId = peerRoute(lan, "learned").id;
    await store.removeRoute("host_a", routeId);
    assert.equal((await store.connect("host_a")).activeRouteKind, "tailscale");
    assert.ok(
      stored[0]!.suppressedRoutes?.includes(routeId),
      "refresh cannot re-add a removed learned route",
    );
    assert.equal(
      (await store.list())[0]!.routes?.some((route) => route.id === routeId),
      false,
    );
    await store.restoreRoutes("host_a");
    assert.equal((await store.connect("host_a")).activeRouteKind, "lan");
    advertised = [tailnet];
    await store.connect("host_a");
    assert.equal(
      (await store.list())[0]!.routes?.length,
      2,
      "an omitted optional observation cannot erase validated route trust",
    );
    assert.equal(
      (await store.connect("host_a")).activeRouteKind,
      "lan",
      "the previously learned route remains usable after an incomplete advertisement",
    );
    await store.removeRoute("host_a", routeId);
    assert.equal(
      (await store.connect("host_a")).activeRouteKind,
      "tailscale",
      "explicit removal still suppresses the retained route",
    );
    assert.equal(JSON.stringify(await store.list()).includes("192.168.1.50"), false);
    assert.equal(JSON.stringify(await store.list()).includes(fixture.caDerBase64), false);
  } finally {
    store.close();
    await fixture.close();
  }
});

test("an aborted preferred-route probe does not count as a LAN failure or block the next check", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const { peerRoute } = await import("./peer-routes.js");
  const fixture = await startPeerTestHost({ lanHostname: "abort-route.local" });
  let now = 100_000;
  const lanTrust = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://abort-route.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  let stored: StoredPeerHost[] = [
    {
      ...saved("host_abort"),
      ...tailnet,
      routes: [peerRoute(lanTrust, "learned")],
      features: ["peer-routes-v1"],
    },
  ];
  let holdProbe = true;
  const server = {
    protocolVersion: 1,
    instanceId: "host_abort",
    capabilities: ["chat:read"],
    features: ["peer-routes-v1"],
  };
  const store = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(stored),
      save: async (next) => {
        stored = structuredClone(next);
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    now: () => now,
    client: (routeTrust) => ({
      json: async (request) => {
        if (request.path !== "/server") return { capabilities: ["chat:read"] };
        if (routeTrust.endpoint !== lanTrust.endpoint) return server;
        if (request.timeoutMs === 3_000) {
          if (holdProbe) {
            await new Promise<never>((_resolve, reject) => {
              const rejectAborted = () => reject(new PeerTransportError("unavailable"));
              if (request.signal?.aborted) rejectAborted();
              request.signal?.addEventListener("abort", rejectAborted, { once: true });
            });
          }
          return server;
        }
        throw new PeerTransportError("unavailable");
      },
      events: async () => {},
    }),
  });
  try {
    assert.equal((await store.connect("host_abort")).activeRouteKind, "tailscale");
    assert.equal(store.routePolicy.nextCheckDelayMs("host_abort", now), 60_000);
    now += 30_000;
    const controller = new AbortController();
    const probe = store.preferReachableRoute("host_abort", controller.signal);
    controller.abort();
    assert.equal(await probe, false);
    assert.equal(
      store.routePolicy.nextCheckDelayMs("host_abort", now),
      60_000,
      "aborted in-flight probe left the backoff untouched",
    );
    holdProbe = false;
    now += 30_000;
    assert.equal(await store.preferReachableRoute("host_abort"), true);
  } finally {
    store.close();
    await fixture.close();
  }
});

test("route parsing rejects public hints and enforces route-specific trust", async () => {
  const { parsePeerRoutes } = await import("./peer-routes.js");
  const route = {
    endpoint: "https://route.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  assert.deepEqual(parsePeerRoutes([route])[0]?.kind, "tailscale");
  for (const candidate of [
    { ...route, endpoint: "http://route.example.ts.net/api/aiden/v1" },
    { ...route, endpoint: "https://8.8.8.8/api/aiden/v1" },
    { ...route, endpoint: "https://route.local/api/aiden/v1" },
    { ...route, addresses: ["8.8.8.8"] },
    { ...route, endpoint: "https://attacker.example/api/aiden/v1" },
  ])
    assert.throws(() => parsePeerRoutes([candidate]));
  const injected = parsePeerRoutes([
    { ...route, credential: "not-a-route-field", enabled: false },
  ])[0]!;
  assert.equal("credential" in injected, false);
  assert.equal("enabled" in injected, false);
  assert.throws(() => parsePeerRoutes([route, route]));
});

test("saved retry admission rejects an earlier pairing before sending credentials", async () => {
  let calls = 0;
  const store = registry([saved()], {
    json: async () => {
      calls++;
      return {};
    },
    events: async () => {},
  });
  try {
    await assert.rejects(
      store.request(
        "host_a",
        {
          method: "POST",
          path: "/chats/chat-1/turns",
          idempotencyKey: "saved-key-12345678",
          body: { message: "Once" },
        },
        undefined,
        { credentialIdentity: "old-device" },
      ),
      /earlier pairing/u,
    );
    assert.equal(calls, 0);
    await store.request("host_a", { path: "/chats" }, undefined, {
      credentialIdentity: "device_a",
    });
    assert.equal(calls, 1);
  } finally {
    store.close();
  }
});

test("LAN-paired peers learn system-trusted Tailscale and safely renew only that route's pin", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const fixture = await startPeerTestHost({ lanHostname: "lan-first.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://lan-first.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  const renewedPin = `sha256/${Buffer.alloc(32, 9).toString("base64")}`;
  let stored = [{ ...saved(), ...lan }];
  let lanOffline = false;
  let renew = false;
  const store = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(stored),
      save: async (next) => {
        stored = structuredClone(next) as typeof stored;
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    bootstrap: ({ endpoint, mode }) => {
      assert.equal(endpoint, tailnet.endpoint);
      assert.equal(mode, "webpki");
      return {
        observedSpki: renewedPin,
        json: async () => ({ protocolVersion: 1, instanceId: "host_a" }),
      };
    },
    client: (routeTrust) => ({
      json: async (request) => {
        if (routeTrust.endpoint === lan.endpoint && lanOffline)
          throw new PeerTransportError("unavailable");
        if (routeTrust.endpoint === tailnet.endpoint) {
          assert.equal(
            routeTrust.caCertificateDerBase64,
            undefined,
            "the LAN CA must not contaminate system trust",
          );
          if (renew && routeTrust.serverSpkiSha256 !== renewedPin)
            throw new PeerTransportError("identity_changed");
        }
        return request.path === "/server"
          ? {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: ["chat:read"],
              features: ["peer-routes-v1"],
              peerRoutes: [
                lan,
                { ...tailnet, serverSpkiSha256: renew ? renewedPin : tailnet.serverSpkiSha256 },
              ],
            }
          : { endpoint: routeTrust.endpoint };
      },
      events: async () => {},
    }),
  });
  try {
    assert.equal((await store.connect("host_a")).activeRouteKind, "lan");
    lanOffline = true;
    renew = true;
    assert.equal((await store.connect("host_a")).activeRouteKind, "tailscale");
    assert.deepEqual(await store.request("host_a", { path: "/chats" }), {
      endpoint: tailnet.endpoint,
    });
    assert.equal((await store.relayTarget("host_a"))?.trust.serverSpkiSha256, renewedPin);
    assert.equal(
      stored[0]!.caCertificateDerBase64,
      fixture.caDerBase64,
      "renewing the alternate must retain the paired LAN trust",
    );
    const { parseStoredPeerHosts } = await import("./peer-host-registry.js");
    const restored = parseStoredPeerHosts(stored);
    assert.equal(
      restored[0]!.routes?.find((route) => route.endpoint === tailnet.endpoint)?.serverSpkiSha256,
      renewedPin,
    );
  } finally {
    store.close();
    await fixture.close();
  }
});

test("route advertisements exclude loopback, virtual bridges, tunnels and public interfaces", async () => {
  const { peerLanInterfaceAddresses } = await import("./peer-routes.js");
  const entry = (address: string, internal = false, family = "IPv4") => ({
    address,
    internal,
    family,
  });
  assert.deepEqual(
    peerLanInterfaceAddresses({
      en0: [entry("192.168.1.7"), entry("fe80::123", false, "IPv6")],
      eth0: [entry("10.1.0.2"), entry("192.168.1.7")],
      lo0: [entry("127.0.0.1", true)],
      bridge100: [entry("192.168.64.1")],
      docker0: [entry("172.17.0.1")],
      utun3: [entry("10.20.0.4")],
      tailscale0: [entry("100.64.0.1")],
      en1: [entry("203.0.113.4")],
    }),
    ["192.168.1.7", "10.1.0.2"],
  );
});

test("a paired private-CA .local host marks a real mDNS TLS collision retryable without leaking bytes, then recovers with unchanged trust", async (t) => {
  const https = await import("node:https");
  const net = await import("node:net");
  const os = await import("node:os");
  const path = await import("node:path");
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { loadOrCreateAidenRemoteTlsIdentity } = await import("./aiden-remote-tls-identity.js");
  const { PeerLanAddresses } = await import("./peer-lan-addresses.js");
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");

  const genuine = await startPeerTestHost({ lanHostname: "collision-studio.local" });
  const intruderDir = await mkdtemp(path.join(os.tmpdir(), "aiden-mdns-collision-"));
  const intruderIdentity = await loadOrCreateAidenRemoteTlsIdentity({
    directory: intruderDir,
    hostnames: ["collision-studio.local"],
  });
  let intruderHttpRequests = 0;
  let intruderDecryptedBytes = 0;
  const intruder = https.createServer(
    { key: intruderIdentity.privateKey, cert: intruderIdentity.certificateChain },
    (_req, res) => {
      intruderHttpRequests += 1;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end('{"protocolVersion":1}');
    },
  );
  intruder.on("secureConnection", (socket) => {
    socket.on("data", (chunk: Buffer) => {
      intruderDecryptedBytes += chunk.length;
    });
  });
  await new Promise<void>((resolve) => intruder.listen(0, "127.0.0.1", resolve));
  const intruderAddress = intruder.address();
  assert.ok(intruderAddress && typeof intruderAddress !== "string");
  const genuinePort = Number(new URL(genuine.lanAddressEndpoint).port);

  let colliding = false;
  const sockets = new Set<import("node:net").Socket>();
  const proxy = net.createServer((downstream) => {
    sockets.add(downstream);
    downstream.on("close", () => sockets.delete(downstream));
    const upstream = net.connect(colliding ? intruderAddress.port : genuinePort, "127.0.0.1");
    sockets.add(upstream);
    upstream.on("close", () => sockets.delete(upstream));
    downstream.on("error", () => upstream.destroy());
    upstream.on("error", () => downstream.destroy());
    downstream.pipe(upstream).pipe(downstream);
  });
  await new Promise<void>((resolve) => proxy.listen(0, "127.0.0.1", resolve));
  const proxyAddress = proxy.address();
  assert.ok(proxyAddress && typeof proxyAddress !== "string");

  const lanAddresses = new PeerLanAddresses((hostname, options, callback) => {
    assert.equal(hostname, "collision-studio.local");
    if (options.all) callback(null, [{ address: "127.0.0.1", family: 4 }]);
    else callback(null, "127.0.0.1", 4);
  });
  let saved: StoredPeerHost[] = [];
  const store = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(saved),
      save: async (next) => {
        saved = structuredClone(next);
      },
    },
    localInstanceId: async () => "install_controller",
    deviceName: "Travel MacBook",
    clientVersion: "1",
    platform: "mac",
    lanAddresses,
  });
  t.after(async () => {
    store.close();
    for (const socket of sockets) socket.destroy();
    await new Promise<void>((resolve) => proxy.close(() => resolve()));
    intruder.closeAllConnections();
    await new Promise<void>((resolve) => intruder.close(() => resolve()));
    await genuine.close();
    await rm(intruderDir, { recursive: true, force: true });
  });

  // Pair cleanly against the genuine host, then point the saved canonical .local port at the switch with no learned addresses.
  const code = genuine.openSetupCode("lan");
  await store.pairWithSetupCode({
    endpoint: genuine.lanAddressEndpoint,
    code,
    instanceId: genuine.instanceId,
  });
  lanAddresses.forget(genuine.instanceId);
  const canonicalEndpoint = `https://collision-studio.local:${proxyAddress.port}/api/aiden/v1`;
  const originalTrust = {
    endpoint: canonicalEndpoint,
    serverSpkiSha256: saved[0]!.serverSpkiSha256,
    caCertificateDerBase64: saved[0]!.caCertificateDerBase64,
  };
  saved = [{ ...saved[0]!, endpoint: canonicalEndpoint, routes: undefined }];
  const reloaded = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(saved),
      save: async (next) => {
        saved = structuredClone(next);
      },
    },
    localInstanceId: async () => "install_controller",
    deviceName: "Travel MacBook",
    clientVersion: "1",
    platform: "mac",
    lanAddresses,
  });
  t.after(() => reloaded.close());

  colliding = true;
  await assert.rejects(reloaded.connect(genuine.instanceId), (error: unknown) => {
    assert.ok(error instanceof PeerTransportError);
    assert.equal(error.code, "identity_changed");
    assert.equal(error.identitySource, "tls");
    assert.equal(error.retryableIdentity, true);
    assert.equal(error.failure, "tls");
    return true;
  });
  assert.equal(intruderHttpRequests, 0, "the colliding responder receives no HTTP request");
  assert.equal(
    intruderDecryptedBytes,
    0,
    "the colliding responder receives no credential or body bytes",
  );
  assert.deepEqual(
    {
      endpoint: saved[0]!.endpoint,
      serverSpkiSha256: saved[0]!.serverSpkiSha256,
      caCertificateDerBase64: saved[0]!.caCertificateDerBase64,
    },
    originalTrust,
    "stored trust stays strictly unchanged",
  );

  // Once mDNS resolves to the paired installation again, connecting succeeds with the unchanged trust.
  colliding = false;
  const view = await reloaded.connect(genuine.instanceId);
  assert.equal(view.state, "connected");
  const server = (await reloaded.request(genuine.instanceId, { path: "/server" })) as {
    instanceId: string;
  };
  assert.equal(server.instanceId, genuine.instanceId);
});

test("route-aware recovery fails over on paired .local TLS collisions but keeps instance mismatches, revocations and non-eligible routes terminal", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const fixture = await startPeerTestHost({ lanHostname: "paired-lan.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://paired-lan.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  let stored: StoredPeerHost[] = [
    {
      ...saved(),
      ...lan,
      routes: [
        { ...tailnet, id: "route_tailscale_12345678", kind: "tailscale", origin: "learned" },
      ],
    },
  ];
  let lanBehavior:
    | "ok"
    | "tls_collision"
    | "instance_mismatch"
    | "revoked"
    | "unclassified_identity" = "tls_collision";
  let tailnetBehavior: "ok" | "tls_captive_portal" = "ok";
  let serverInstanceId = "host_a";
  const attempted: string[] = [];

  const store = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(stored),
      save: async (next) => {
        stored = structuredClone(next);
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    bootstrap: () => ({
      observedSpki: undefined,
      json: async () => {
        throw new PeerTransportError("identity_changed", undefined, undefined, "tls", {
          identitySource: "tls",
        });
      },
    }),
    client: (routeTrust) => ({
      json: async (request) => {
        attempted.push(`${routeTrust.endpoint}${request.path}`);
        if (routeTrust.endpoint === lan.endpoint) {
          if (lanBehavior === "tls_collision") {
            throw new PeerTransportError("identity_changed", undefined, undefined, "tls", {
              identitySource: "tls",
            });
          }
          if (lanBehavior === "revoked") {
            throw new PeerTransportError("authentication_required", 401);
          }
          if (lanBehavior === "unclassified_identity") {
            throw new PeerTransportError("identity_changed");
          }
          if (lanBehavior === "instance_mismatch") {
            return {
              protocolVersion: 1,
              instanceId: "replacement_host",
              capabilities: ["chat:read"],
              features: [],
            };
          }
        }
        if (routeTrust.endpoint === tailnet.endpoint && tailnetBehavior === "tls_captive_portal") {
          throw new PeerTransportError("identity_changed", undefined, undefined, "tls", {
            identitySource: "tls",
          });
        }
        return {
          protocolVersion: 1,
          instanceId: serverInstanceId,
          capabilities: ["chat:read"],
          features: ["peer-routes-v1"],
        };
      },
      events: async () => {},
    }),
  });
  try {
    // Paired .local route with no learned addresses fails TLS -> falls over to trusted Tailscale route.
    assert.equal((await store.connect("host_a")).activeRouteKind, "tailscale");

    // If a learned Tailscale fallback also hits a non-WebPKI TLS interception, the paired .local TLS error stays retryable.
    tailnetBehavior = "tls_captive_portal";
    await assert.rejects(store.connect("host_a"), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.code, "identity_changed");
      assert.equal(error.identitySource, "tls");
      assert.equal(error.retryableIdentity, true);
      return true;
    });
    tailnetBehavior = "ok";

    // An authenticated /server instanceId mismatch is terminal and never falls over to Tailscale.
    attempted.length = 0;
    lanBehavior = "instance_mismatch";
    await assert.rejects(store.connect("host_a"), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.code, "identity_changed");
      assert.equal(error.identitySource, "instance");
      assert.equal(error.retryableIdentity, false);
      return true;
    });
    assert.deepEqual(
      attempted,
      [`${lan.endpoint}/server`],
      "instance mismatch never tries alternate routes",
    );

    // Revocation stops route failover immediately too.
    attempted.length = 0;
    lanBehavior = "revoked";
    await assert.rejects(
      store.connect("host_a"),
      (error: unknown) =>
        error instanceof PeerTransportError && error.code === "authentication_required",
    );
    assert.deepEqual(attempted, [`${lan.endpoint}/server`]);

    // Unclassified identity_changed errors stay conservative (non-retryable).
    lanBehavior = "unclassified_identity";
    await assert.rejects(store.connect("host_a"), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.code, "identity_changed");
      assert.equal(error.retryableIdentity, false);
      return true;
    });

    // probe() on an already-verified connection marks a /server instanceId mismatch as "instance" (terminal) and clears verification.
    lanBehavior = "ok";
    assert.equal((await store.connect("host_a")).activeRouteKind, "lan");
    serverInstanceId = "replacement_after_connect";
    await assert.rejects(store.probe("host_a"), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.code, "identity_changed");
      assert.equal(error.identitySource, "instance");
      assert.equal(error.retryableIdentity, false);
      return true;
    });
    assert.equal((await store.list())[0]?.state, "unavailable");

    // Non-eligible routes (IP literal with private CA, .local without CA, paired Tailscale) stay non-retryable.
    for (const nonEligible of [
      {
        ...saved("host_ip"),
        endpoint: "https://127.0.0.1:7319/api/aiden/v1",
        caCertificateDerBase64: fixture.caDerBase64,
      },
      {
        ...saved("host_nocert"),
        endpoint: "https://nocert.local:7319/api/aiden/v1",
        caCertificateDerBase64: undefined,
      },
      { ...saved("host_ts"), endpoint: tailnet.endpoint, caCertificateDerBase64: undefined },
    ]) {
      const single = new PeerHostRegistry({
        storage: { load: async () => [nonEligible], save: async () => {} },
        localInstanceId: async () => "self",
        deviceName: "Desktop",
        clientVersion: "1",
        platform: "mac",
        bootstrap: () => ({
          observedSpki: undefined,
          json: async () => {
            throw new PeerTransportError("identity_changed", undefined, undefined, "tls", {
              identitySource: "tls",
            });
          },
        }),
        client: () => ({
          json: async () => {
            throw new PeerTransportError("identity_changed", undefined, undefined, "tls", {
              identitySource: "tls",
            });
          },
          events: async () => {},
        }),
      });
      await assert.rejects(single.connect(nonEligible.id), (error: unknown) => {
        assert.ok(error instanceof PeerTransportError);
        assert.equal(error.code, "identity_changed");
        assert.equal(error.identitySource, "tls");
        assert.equal(error.retryableIdentity, false, nonEligible.id);
        return true;
      });
      single.close();
    }
  } finally {
    store.close();
    await fixture.close();
  }
});

test("verification accepts hosts advertising more than 64 serverCapabilities and classifies malformed /server payloads as invalid_response", async () => {
  const { AIDEN_REMOTE_CAPABILITIES } = await import("./aiden-remote-protocol.js");
  const { PEER_MAX_CAPABILITIES } = await import("./peer-host-registry.js");
  assert.ok(
    PEER_MAX_CAPABILITIES > AIDEN_REMOTE_CAPABILITIES.length,
    `client cap (${PEER_MAX_CAPABILITIES}) must exceed total capability vocabulary (${AIDEN_REMOTE_CAPABILITIES.length})`,
  );

  // Reproduces the v0.73.0 regression: a host advertising >64 serverCapabilities must connect and negotiate cleanly.
  const fullVocabulary = [...AIDEN_REMOTE_CAPABILITIES];
  assert.ok(fullVocabulary.length > 64);
  const { store, requests, stored } = scripted(
    {
      capabilities: ["server:read", "chat:read"],
      features: ["host-events-v1"],
      serverCapabilities: fullVocabulary,
    },
    (input) =>
      input.path === "/device/capabilities"
        ? { capabilities: ["server:read", "chat:read", "host:events"] }
        : { ok: true },
  );
  const view = await store.connect("host_a");
  assert.equal(view.id, "host_a");
  assert.ok(stored()[0]!.capabilities.includes("host:events"));
  assert.deepEqual(
    requests
      .filter((request) => request.path === "/device/capabilities")
      .map((request) => request.body),
    [{ accepts: ["host:events", "attachments:raw"] }],
  );
  store.close();

  // Malformed /server responses surface as PeerTransportError("invalid_response"), not a generic Error that UIs blame on Tailscale.
  for (const malformed of [
    {
      capabilities: ["server:read"],
      serverCapabilities: Array.from(
        { length: PEER_MAX_CAPABILITIES + 1 },
        (_, index) => `cap:${index}`,
      ),
    },
    { capabilities: "not-an-array" },
  ]) {
    const broken = scripted(malformed, () => ({ ok: true }));
    await assert.rejects(broken.store.connect("host_a"), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.code, "invalid_response");
      return true;
    });
    broken.store.close();
  }

  // probe() on an already-connected host also classifies malformed /server payloads as invalid_response.
  let corruptProbe = false;
  let hosts: StoredPeerHost[] = [
    {
      id: "host_a",
      name: "Work",
      deviceId: "device_1",
      credential: "c".repeat(43),
      enabled: true,
      endpoint: "https://work.example/api/aiden/v1",
      serverSpkiSha256: `sha256/${"A".repeat(43)}=`,
      capabilities: ["server:read"],
      features: [],
    },
  ];
  const probeRegistry = new PeerHostRegistry({
    storage: {
      load: async () => hosts,
      save: async (next) => {
        hosts = next;
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: async () =>
        corruptProbe
          ? { protocolVersion: 1, instanceId: "host_a", capabilities: "bad" }
          : { protocolVersion: 1, instanceId: "host_a", capabilities: ["server:read"] },
      events: async () => ({ reason: "eof" as const }),
    }),
  });
  await probeRegistry.connect("host_a");
  corruptProbe = true;
  await assert.rejects(probeRegistry.probe("host_a"), (error: unknown) => {
    assert.ok(error instanceof PeerTransportError);
    assert.equal(error.code, "invalid_response");
    return true;
  });
  probeRegistry.close();
});

test("connect batches all advertised grants into one POST and coalesces storage saves across happy, legacy, 400 fallback, slow WAN, and dropped-connection cases", async () => {
  const allFeatures = [
    "chat-tasks-v1",
    "chat-agents-v1",
    "chat-question-prompts-v1",
    "chat-skills-v1",
    "host-events-v1",
    "run-streams-v1",
    "run-control-v1",
    "bot-activity-v1",
    "bot-durable-session-v1",
  ];
  const baseCaps = [
    "server:read",
    "chat:read",
    "chat:write",
    "workspace:read",
    "bot:read",
    "bot:write",
  ];
  const allNegotiated = [
    "tasks:read",
    "agents:read",
    "questions:respond",
    "skills:invoke",
    "host:events",
    "runs:observe",
    "runs:control",
    "bot:activity",
    "bot:handoffs",
    "bot:handoff-notes",
    "bot:handoff-on-mac",
    "bot:images",
    "bot:cards",
    "bot:access-requests",
    "bot:plans",
    "attachments:raw",
  ];

  // 1. Modern host advertising all capabilities: 1 batched POST, 1 client save, exact final grants.
  {
    let hosts: StoredPeerHost[] = [{ ...saved(), capabilities: [...baseCaps], features: [] }];
    let saves = 0;
    const held = new Set(baseCaps);
    const posts: string[][] = [];
    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(hosts),
        save: async (next) => {
          saves += 1;
          hosts = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async (input) => {
          if (input.path === "/server") {
            return {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: [...held],
              features: allFeatures,
              serverCapabilities: [...baseCaps, ...allNegotiated],
            };
          }
          if (input.path === "/device/capabilities") {
            const accepts = (input.body as { accepts: string[] }).accepts;
            posts.push(accepts);
            for (const grant of accepts) held.add(grant);
            return { capabilities: [...held] };
          }
          throw new Error(`Unexpected path: ${input.path}`);
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });
    const view = await store.connect("host_a");
    assert.deepEqual(posts, [allNegotiated]);
    assert.equal(
      saves,
      2,
      "verify() saves once for /server feature refresh and once after batched negotiation (down from 10)",
    );
    assert.deepEqual([...view.capabilities].sort(), [...baseCaps, ...allNegotiated].sort());
    assert.deepEqual([...hosts[0]!.features].sort(), [...allFeatures].sort());
    store.close();
  }

  // 2. Older host omitting serverCapabilities: legacy batch-only probing, never asks own_call grants.
  {
    let hosts: StoredPeerHost[] = [{ ...saved(), capabilities: [...baseCaps], features: [] }];
    let saves = 0;
    const held = new Set(baseCaps);
    const posts: string[][] = [];
    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(hosts),
        save: async (next) => {
          saves += 1;
          hosts = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async (input) => {
          if (input.path === "/server") {
            return {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: [...held],
              features: allFeatures,
            };
          }
          if (input.path === "/device/capabilities") {
            const accepts = (input.body as { accepts: string[] }).accepts;
            posts.push(accepts);
            for (const grant of accepts) held.add(grant);
            return { capabilities: [...held] };
          }
          throw new Error(`Unexpected path: ${input.path}`);
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });
    const view = await store.connect("host_a");
    const legacyBatch = allNegotiated.slice(0, 8);
    assert.deepEqual(posts, [legacyBatch]);
    assert.equal(saves, 2);
    assert.deepEqual([...view.capabilities].sort(), [...baseCaps, ...legacyBatch].sort());
    store.close();
  }

  // 3. Buggy/strict host returning HTTP 400 on combined batch: falls back cleanly, gets all supported grants, coalesces negotiation saves into 1 final write.
  {
    let hosts: StoredPeerHost[] = [
      { ...saved(), capabilities: [...baseCaps], features: allFeatures },
    ];
    let saves = 0;
    const held = new Set(baseCaps);
    const posts: string[][] = [];
    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(hosts),
        save: async (next) => {
          saves += 1;
          hosts = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async (input) => {
          if (input.path === "/server") {
            return {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: [...held],
              features: allFeatures,
              serverCapabilities: [...baseCaps, ...allNegotiated],
            };
          }
          if (input.path === "/device/capabilities") {
            const accepts = (input.body as { accepts: string[] }).accepts;
            posts.push(accepts);
            if (accepts.includes("bot:plans") || accepts.includes("attachments:raw")) {
              throw new PeerTransportError("request_failed", 400, {
                code: "invalid_request",
                retryable: false,
              });
            }
            for (const grant of accepts) held.add(grant);
            return { capabilities: [...held] };
          }
          throw new Error(`Unexpected path: ${input.path}`);
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });
    const view = await store.connect("host_a");
    assert.equal(posts.length, 10, "1 combined batch attempt + 1 legacy batch + 8 own_call probes");
    assert.deepEqual(posts[0], allNegotiated);
    assert.equal(
      saves,
      1,
      "fallback negotiation coalesces all intermediate grant updates into 1 save",
    );
    const expected = [
      ...baseCaps,
      ...allNegotiated.filter((g) => g !== "bot:plans" && g !== "attachments:raw"),
    ];
    assert.deepEqual([...view.capabilities].sort(), expected.sort());
    store.close();
  }

  // 4. Slow WAN RTT: batched negotiation completes in 2 HTTP round-trips instead of 10.
  {
    const rttMs = 40;
    let hosts: StoredPeerHost[] = [{ ...saved(), capabilities: [...baseCaps], features: [] }];
    let httpCalls = 0;
    const held = new Set(baseCaps);
    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(hosts),
        save: async (next) => {
          hosts = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async (input) => {
          httpCalls += 1;
          await new Promise((resolve) => setTimeout(resolve, rttMs));
          if (input.path === "/server") {
            return {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: [...held],
              features: allFeatures,
              serverCapabilities: [...baseCaps, ...allNegotiated],
            };
          }
          const accepts = (input.body as { accepts: string[] }).accepts;
          for (const grant of accepts) held.add(grant);
          return { capabilities: [...held] };
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });
    const t0 = performance.now();
    const view = await store.connect("host_a");
    const elapsed = performance.now() - t0;
    assert.equal(httpCalls, 2);
    assert.ok(
      elapsed < rttMs * 6,
      `expected ~2 RTTs (${rttMs * 2}ms), got ${elapsed.toFixed(1)}ms`,
    );
    assert.equal(view.capabilities.length, baseCaps.length + allNegotiated.length);
    store.close();
  }

  // 5. Dropped connection / timeout mid-fallback: preserves partial grants in 1 coalesced save, stops hammering dead socket, retries cleanly on next connect.
  {
    let hosts: StoredPeerHost[] = [
      { ...saved(), capabilities: [...baseCaps], features: allFeatures },
    ];
    let saves = 0;
    let phase: "flaky" | "healthy" = "flaky";
    const held = new Set(baseCaps);
    const posts: string[][] = [];
    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(hosts),
        save: async (next) => {
          saves += 1;
          hosts = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async (input) => {
          if (input.path === "/server") {
            return {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: [...held],
              features: allFeatures,
              serverCapabilities: [...baseCaps, ...allNegotiated],
            };
          }
          const accepts = (input.body as { accepts: string[] }).accepts;
          posts.push(accepts);
          if (phase === "flaky") {
            // Combined batch rejected with 400 -> triggers fallback.
            if (accepts.length === allNegotiated.length) {
              throw new PeerTransportError("request_failed", 400);
            }
            // Connection drops right after legacy batch + bot:handoffs succeed.
            if (accepts.includes("bot:handoff-notes")) {
              throw new PeerTransportError("unavailable", undefined, undefined, "timeout");
            }
          }
          for (const grant of accepts) held.add(grant);
          return { capabilities: [...held] };
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });

    const first = await store.connect("host_a");
    // Stopped immediately on timeout instead of sending the remaining 6 probes on a dead connection.
    assert.equal(
      posts.length,
      4,
      "1 combined 400 + legacy batch + bot:handoffs + bot:handoff-notes timeout",
    );
    assert.equal(saves, 1, "partial grants won before timeout are still persisted once");
    assert.ok(first.capabilities.includes("tasks:read"), "legacy batch grant preserved");
    assert.ok(first.capabilities.includes("bot:handoffs"), "earlier own_call grant preserved");
    assert.equal(first.capabilities.includes("bot:handoff-notes"), false);
    assert.deepEqual([...hosts[0]!.capabilities].sort(), [...first.capabilities].sort());

    // Next reconnect retries only the remaining missing grants in one batched POST.
    phase = "healthy";
    posts.length = 0;
    const second = await store.connect("host_a");
    assert.equal(posts.length, 1);
    assert.deepEqual(posts[0], allNegotiated.slice(9));
    assert.equal(saves, 2);
    assert.deepEqual([...second.capabilities].sort(), [...baseCaps, ...allNegotiated].sort());
    store.close();
  }
});

test("interrupted negotiation never leaves revoked wider permissions persisted from an earlier session", async () => {
  const widerCaps = [
    "server:read",
    "chat:read",
    "bot:read",
    "bot:write",
    "bot:activity",
    "bot:handoffs",
  ];
  const narrowedCaps = ["server:read", "chat:read", "bot:read", "bot:write"];
  let hosts: StoredPeerHost[] = [
    {
      ...saved(),
      capabilities: [...widerCaps],
      features: ["bot-durable-session-v1", "bot-activity-v1"],
    },
  ];
  const held = new Set(narrowedCaps);
  const posts: string[][] = [];
  const abortController = new AbortController();
  let enteredCapabilitiesPost!: () => void;
  const capabilitiesPostStarted = new Promise<void>((resolve) => {
    enteredCapabilitiesPost = resolve;
  });

  const store = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(hosts),
      save: async (next) => {
        hosts = structuredClone(next);
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => ({
      json: async (input) => {
        if (input.path === "/server") {
          return {
            protocolVersion: 1,
            instanceId: "host_a",
            capabilities: [...held],
            features: ["bot-durable-session-v1", "bot-activity-v1"],
            // Host revoked bot:handoffs and bot:activity, and only advertises bot:activity now.
            serverCapabilities: [...narrowedCaps, "bot:activity"],
          };
        }
        if (input.path === "/device/capabilities") {
          const accepts = (input.body as { accepts: string[] }).accepts;
          posts.push(accepts);
          if (posts.length === 1) {
            enteredCapabilitiesPost();
            await new Promise<void>((_, reject) => {
              input.signal?.addEventListener("abort", () => reject(new Error("aborted")), {
                once: true,
              });
            });
          }
          for (const grant of accepts) held.add(grant);
          return { capabilities: [...held] };
        }
        throw new Error(`Unexpected path: ${input.path}`);
      },
      events: async () => ({ reason: "eof" as const }),
    }),
  });

  const firstAttempt = store.connect("host_a", abortController.signal);
  await capabilitiesPostStarted;
  // Even before POST /device/capabilities settles, the narrowed grants from GET /server are already persisted.
  assert.deepEqual([...hosts[0]!.capabilities].sort(), [...narrowedCaps].sort());
  abortController.abort();
  await assert.rejects(firstAttempt, /superseded/);
  assert.deepEqual(
    [...hosts[0]!.capabilities].sort(),
    [...narrowedCaps].sort(),
    "interrupted negotiation must not retain old wider permissions",
  );

  // Because the interrupted negotiation did not complete, the next connect still negotiates missing advertised grants.
  const second = await store.connect("host_a");
  assert.equal(posts.length, 2);
  assert.deepEqual(posts[1], ["bot:activity"]);
  assert.deepEqual([...second.capabilities].sort(), [...narrowedCaps, "bot:activity"].sort());
  store.close();
});

test("failed capability persistence does not mark a host permanently negotiated when new grants are later advertised", async () => {
  // Case A: final coalesced save after POST /device/capabilities rejects -> next connect retries and picks up newly advertised grants.
  {
    const baseCaps = ["server:read", "chat:read", "bot:read", "bot:write"];
    const features = ["bot-durable-session-v1", "bot-activity-v1"];
    let hosts: StoredPeerHost[] = [
      { ...saved(), capabilities: [...baseCaps], features: [...features] },
    ];
    const held = new Set(baseCaps);
    let failSave = true;
    let advertised = [...baseCaps, "bot:activity"];
    const posts: string[][] = [];

    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(hosts),
        save: async (next) => {
          if (failSave) throw new Error("disk full");
          hosts = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async (input) => {
          if (input.path === "/server") {
            return {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: [...held],
              features,
              serverCapabilities: advertised,
            };
          }
          if (input.path === "/device/capabilities") {
            const accepts = (input.body as { accepts: string[] }).accepts;
            posts.push(accepts);
            for (const grant of accepts) held.add(grant);
            return { capabilities: [...held] };
          }
          throw new Error(`Unexpected path: ${input.path}`);
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });

    await assert.rejects(store.connect("host_a"), /disk full/);
    assert.deepEqual(posts, [["bot:activity"]]);
    assert.deepEqual([...hosts[0]!.capabilities].sort(), [...baseCaps].sort());

    // Persistence recovers and the host now also advertises a newly eligible grant (bot:handoffs).
    failSave = false;
    advertised = [...baseCaps, "bot:activity", "bot:handoffs"];
    const view = await store.connect("host_a");
    assert.equal(
      posts.length,
      2,
      "subsequent connect must still negotiate after a failed final save",
    );
    assert.deepEqual(posts[1], ["bot:handoffs"]);
    assert.deepEqual(
      [...view.capabilities].sort(),
      [...baseCaps, "bot:activity", "bot:handoffs"].sort(),
    );
    assert.deepEqual([...hosts[0]!.capabilities].sort(), [...view.capabilities].sort());
    store.close();
  }

  // Case B: save rejects on a connect where no grant POST ran yet -> next connect with a newly advertised grant sends POST /device/capabilities.
  {
    const baseCaps = ["server:read", "chat:read", "bot:read", "bot:write"];
    let hosts: StoredPeerHost[] = [{ ...saved(), capabilities: [...baseCaps], features: [] }];
    const held = new Set(baseCaps);
    let failSave = true;
    let advertised = [...baseCaps];
    const posts: string[][] = [];

    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(hosts),
        save: async (next) => {
          if (failSave) throw new Error("storage locked");
          hosts = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: () => ({
        json: async (input) => {
          if (input.path === "/server") {
            return {
              protocolVersion: 1,
              instanceId: "host_a",
              capabilities: [...held],
              features: ["bot-durable-session-v1", "bot-activity-v1"],
              serverCapabilities: advertised,
            };
          }
          if (input.path === "/device/capabilities") {
            const accepts = (input.body as { accepts: string[] }).accepts;
            posts.push(accepts);
            for (const grant of accepts) held.add(grant);
            return { capabilities: [...held] };
          }
          throw new Error(`Unexpected path: ${input.path}`);
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });

    await assert.rejects(store.connect("host_a"), /storage locked/);
    assert.equal(posts.length, 0);

    failSave = false;
    advertised = [...baseCaps, "bot:activity", "bot:handoffs"];
    const view = await store.connect("host_a");
    assert.deepEqual(posts, [["bot:activity", "bot:handoffs"]]);
    assert.deepEqual(
      [...view.capabilities].sort(),
      [...baseCaps, "bot:activity", "bot:handoffs"].sort(),
    );
    store.close();
  }
});

test("concurrent route racing fails over past a silent LAN within 500 ms, aborts losing probes, and releases unary slots", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const { peerRoute } = await import("./peer-routes.js");
  const fixture = await startPeerTestHost({ lanHostname: "silent-lan.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://silent-lan.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  let stored: StoredPeerHost[] = [
    {
      ...saved(),
      ...tailnet,
      capabilities: ["server:read", "chat:read"],
      features: ["peer-routes-v1", "host-events-v1"],
      routes: [peerRoute(lan, "learned")],
    },
  ];
  let lanAborted = false;
  const negotiatedEndpoints: string[] = [];
  const heldUnary: Array<() => void> = [];

  const store = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(stored),
      save: async (next) => {
        stored = structuredClone(next);
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: (routeTrust) => ({
      json: async (input) => {
        if (input.path === "/device/capabilities") {
          negotiatedEndpoints.push(routeTrust.endpoint);
          return { capabilities: ["server:read", "chat:read", "host:events"] };
        }
        if (input.path !== "/server") {
          return new Promise((resolve) => heldUnary.push(() => resolve({ ok: true })));
        }
        if (routeTrust.endpoint === lan.endpoint) {
          return new Promise((_resolve, reject) => {
            const onAbort = () => {
              lanAborted = true;
              reject(new Error("aborted"));
            };
            if (input.signal?.aborted) onAbort();
            else input.signal?.addEventListener("abort", onAbort, { once: true });
          });
        }
        await new Promise((resolve) => setTimeout(resolve, 100));
        return {
          protocolVersion: 1,
          instanceId: "host_a",
          capabilities: ["server:read", "chat:read"],
          features: ["peer-routes-v1", "host-events-v1"],
          serverCapabilities: ["server:read", "chat:read", "host:events"],
        };
      },
      events: async () => ({ reason: "eof" as const }),
    }),
  });

  try {
    const startedAt = performance.now();
    const view = await store.connect("host_a");
    const elapsedMs = performance.now() - startedAt;
    assert.equal(view.activeRouteKind, "tailscale");
    assert.equal(view.state, "connected");
    assert.ok(
      elapsedMs < 500,
      `expected silent-LAN failover in < 500 ms, took ${elapsedMs.toFixed(1)} ms`,
    );
    assert.equal(lanAborted, true, "losing silent LAN probe must be aborted immediately");
    assert.deepEqual(
      negotiatedEndpoints,
      [tailnet.endpoint],
      "capability negotiation must run only on the winning route",
    );

    // Verify no unary slot leaked: all 8 PEER_UNARY_PER_HOST slots must be available.
    const unary = Array.from({ length: 8 }, () => store.request("host_a", { path: "/chats" }));
    await new Promise((resolve) => setTimeout(resolve, 15));
    assert.equal(heldUnary.length, 8, "all 8 unary slots must be free after connect() settles");
    for (const release of heldUnary.splice(0)) release();
    assert.deepEqual(await Promise.all(unary), Array(8).fill({ ok: true }));
  } finally {
    store.close();
    await fixture.close();
  }
});

test("concurrent route racing prefers LAN within the 100 ms grace window and aborts Tailscale when LAN answers first", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const { peerRoute } = await import("./peer-routes.js");
  const fixture = await startPeerTestHost({ lanHostname: "grace-lan.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://grace-lan.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };

  // Case A: Tailscale answers first (20 ms), LAN answers within the 100 ms grace window (60 ms) -> LAN wins.
  {
    let stored: StoredPeerHost[] = [
      {
        ...saved(),
        ...tailnet,
        capabilities: ["server:read", "chat:read"],
        features: ["peer-routes-v1", "host-events-v1"],
        routes: [peerRoute(lan, "learned")],
      },
    ];
    const negotiatedEndpoints: string[] = [];
    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(stored),
        save: async (next) => {
          stored = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: (routeTrust) => ({
        json: async (input) => {
          if (input.path === "/device/capabilities") {
            negotiatedEndpoints.push(routeTrust.endpoint);
            return { capabilities: ["server:read", "chat:read", "host:events"] };
          }
          const delayMs = routeTrust.endpoint === lan.endpoint ? 60 : 20;
          await new Promise((resolve) => setTimeout(resolve, delayMs));
          return {
            protocolVersion: 1,
            instanceId: "host_a",
            capabilities: ["server:read", "chat:read"],
            features: ["peer-routes-v1", "host-events-v1"],
            serverCapabilities: ["server:read", "chat:read", "host:events"],
          };
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });
    try {
      const view = await store.connect("host_a");
      assert.equal(view.activeRouteKind, "lan");
      assert.deepEqual(
        negotiatedEndpoints,
        [lan.endpoint],
        "only the winning LAN route may run capability negotiation",
      );
    } finally {
      store.close();
    }
  }

  // Case B: LAN answers in 25 ms while Tailscale is still in flight -> LAN wins immediately and aborts Tailscale.
  {
    let stored: StoredPeerHost[] = [
      {
        ...saved(),
        ...tailnet,
        capabilities: ["server:read", "chat:read"],
        features: ["peer-routes-v1"],
        routes: [peerRoute(lan, "learned")],
      },
    ];
    let tailscaleStarted = false;
    let tailscaleAborted = false;
    const store = new PeerHostRegistry({
      storage: {
        load: async () => structuredClone(stored),
        save: async (next) => {
          stored = structuredClone(next);
        },
      },
      localInstanceId: async () => "self",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
      client: (routeTrust) => ({
        json: async (input) => {
          if (routeTrust.endpoint === tailnet.endpoint) {
            tailscaleStarted = true;
            return new Promise((_resolve, reject) => {
              const onAbort = () => {
                tailscaleAborted = true;
                reject(new Error("aborted"));
              };
              if (input.signal?.aborted) onAbort();
              else input.signal?.addEventListener("abort", onAbort, { once: true });
            });
          }
          await new Promise((resolve) => setTimeout(resolve, 25));
          return {
            protocolVersion: 1,
            instanceId: "host_a",
            capabilities: ["server:read", "chat:read"],
            features: ["peer-routes-v1"],
          };
        },
        events: async () => ({ reason: "eof" as const }),
      }),
    });
    try {
      const view = await store.connect("host_a");
      assert.equal(view.activeRouteKind, "lan");
      assert.equal(tailscaleStarted, true);
      assert.equal(tailscaleAborted, true, "in-flight Tailscale probe must abort when LAN wins");
    } finally {
      store.close();
      await fixture.close();
    }
  }
});

test("caller abort cancels all concurrent route probes immediately and releases unary slots", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const { peerRoute } = await import("./peer-routes.js");
  const fixture = await startPeerTestHost({ lanHostname: "caller-abort.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://caller-abort.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  const stored: StoredPeerHost[] = [
    {
      ...saved(),
      ...tailnet,
      routes: [peerRoute(lan, "learned")],
    },
  ];
  const started = new Set<string>();
  const aborted = new Set<string>();
  let bothStarted!: () => void;
  const ready = new Promise<void>((resolve) => {
    bothStarted = resolve;
  });

  const store = new PeerHostRegistry({
    storage: { load: async () => structuredClone(stored), save: async () => {} },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: (routeTrust) => ({
      json: async (input) => {
        if (input.path !== "/server") return { ok: true };
        started.add(routeTrust.endpoint);
        if (started.size === 2) bothStarted();
        return new Promise((_resolve, reject) => {
          const onAbort = () => {
            aborted.add(routeTrust.endpoint);
            reject(new Error("aborted"));
          };
          if (input.signal?.aborted) onAbort();
          else input.signal?.addEventListener("abort", onAbort, { once: true });
        });
      },
      events: async () => ({ reason: "eof" as const }),
    }),
  });

  try {
    const controller = new AbortController();
    const pending = store.connect("host_a", controller.signal);
    await ready;
    controller.abort();
    await assert.rejects(pending, /superseded/);
    assert.deepEqual(
      [...aborted].sort(),
      [lan.endpoint, tailnet.endpoint].sort(),
      "both concurrent route probes must abort immediately on caller abort",
    );
  } finally {
    store.close();
    await fixture.close();
  }
});

test("concurrent all-route failures preserve fallbackBlocked paired-route error precedence regardless of settlement order", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const fixture = await startPeerTestHost({ lanHostname: "order-error.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://order-error.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  const stored: StoredPeerHost[] = [
    {
      ...saved(),
      ...lan,
      routes: [
        { ...tailnet, id: "route_tailscale_12345678", kind: "tailscale", origin: "learned" },
      ],
    },
  ];

  const store = new PeerHostRegistry({
    storage: { load: async () => structuredClone(stored), save: async () => {} },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    bootstrap: () => ({
      observedSpki: undefined,
      json: async () => {
        throw new PeerTransportError("identity_changed", undefined, undefined, "tls", {
          identitySource: "tls",
        });
      },
    }),
    client: (routeTrust) => ({
      json: async () => {
        // Tailscale fails faster (10 ms) with non-retryable TLS identity_changed,
        // while paired .local LAN fails slower (35 ms) with retryable TLS identity_changed.
        const delayMs = routeTrust.endpoint === lan.endpoint ? 35 : 10;
        await new Promise((resolve) => setTimeout(resolve, delayMs));
        throw new PeerTransportError("identity_changed", undefined, undefined, "tls", {
          identitySource: "tls",
        });
      },
      events: async () => ({ reason: "eof" as const }),
    }),
  });

  try {
    await assert.rejects(store.connect("host_a"), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.code, "identity_changed");
      assert.equal(error.identitySource, "tls");
      assert.equal(
        error.retryableIdentity,
        true,
        "paired .local retryable TLS error must win over learned Tailscale non-retryable TLS error",
      );
      return true;
    });
    assert.equal((await store.list())[0]?.state, "unavailable");
  } finally {
    store.close();
    await fixture.close();
  }
});

test("losing probe that ignores AbortSignal releases its unary slot and never mutates host state", async () => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const { peerRoute } = await import("./peer-routes.js");
  const fixture = await startPeerTestHost({ lanHostname: "zombie-probe.local" });
  const lan = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://zombie-probe.example.ts.net/api/aiden/v1",
    serverSpkiSha256: trust.serverSpkiSha256,
  };
  const stored: StoredPeerHost[] = [
    {
      ...saved(),
      ...tailnet,
      routes: [peerRoute(lan, "learned")],
    },
  ];
  let resolveLanLate!: (value: unknown) => void;
  const heldUnary: Array<() => void> = [];

  const store = new PeerHostRegistry({
    storage: { load: async () => structuredClone(stored), save: async () => {} },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: (routeTrust) => ({
      json: async (input) => {
        if (input.path !== "/server") {
          return new Promise((resolve) => heldUnary.push(() => resolve({ ok: true })));
        }
        if (routeTrust.endpoint === lan.endpoint) {
          // Deliberately ignores input.signal to simulate a stuck transport.
          return new Promise((resolve) => {
            resolveLanLate = resolve;
          });
        }
        await new Promise((resolve) => setTimeout(resolve, 20));
        return {
          protocolVersion: 1,
          instanceId: "host_a",
          capabilities: ["chat:read"],
          features: ["peer-routes-v1"],
        };
      },
      events: async () => ({ reason: "eof" as const }),
    }),
  });

  try {
    const view = await store.connect("host_a");
    assert.equal(view.activeRouteKind, "tailscale");

    // All 8 unary slots must already be free even though the losing LAN promise never settled.
    const unary = Array.from({ length: 8 }, () => store.request("host_a", { path: "/chats" }));
    await new Promise((resolve) => setTimeout(resolve, 15));
    assert.equal(heldUnary.length, 8);
    for (const release of heldUnary.splice(0)) release();
    assert.deepEqual(await Promise.all(unary), Array(8).fill({ ok: true }));

    // Even if the losing LAN promise resolves late, host state remains Tailscale + connected.
    resolveLanLate({
      protocolVersion: 1,
      instanceId: "host_a",
      capabilities: ["chat:read"],
      features: ["peer-routes-v1"],
    });
    await new Promise((resolve) => setTimeout(resolve, 15));
    const after = (await store.list())[0]!;
    assert.equal(after.activeRouteKind, "tailscale");
    assert.equal(after.state, "connected");
  } finally {
    store.close();
    await fixture.close();
  }
});
