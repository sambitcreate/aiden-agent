import assert from "node:assert/strict";
import test from "node:test";
import { createPushSender } from "./push-client.js";
import type { RelaySendRequest } from "./push-relay-contract.js";

const SAMPLE_REQ: RelaySendRequest = {
  platform: "ios",
  environment: "production",
  token: "a".repeat(64),
  kind: "test",
  thread: "test",
  pairing: "0123456789abcdef",
  sealed: Buffer.from("sealed-test-payload").toString("base64"),
};

test("refuses invalid origins and only sends to the configured fixed origin with redirect: error", async () => {
  assert.throws(() =>
    createPushSender({
      origin: "https://relay.example.com/extra/path",
      fetch: globalThis.fetch,
      env: {},
      signal: new AbortController().signal,
    }),
  );
  let calledUrl: string | undefined;
  let calledRedirect: RequestRedirect | undefined;
  let calledAuth: string | undefined;
  const sender = createPushSender({
    origin: "https://relay.example.com",
    authToken: "host-sender-secret",
    fetch: async (input, init) => {
      calledUrl = String(input);
      calledRedirect = init?.redirect;
      calledAuth = (init?.headers as Record<string, string> | undefined)?.authorization;
      return new Response(JSON.stringify({ status: "sent" }), { status: 200 });
    },
    env: {},
    signal: new AbortController().signal,
  });
  assert.equal(sender.isConfigured?.(), true);
  assert.equal(await sender.send(SAMPLE_REQ), "sent");
  assert.equal(calledUrl, "https://relay.example.com/v1/send");
  assert.equal(calledRedirect, "error");
  assert.equal(calledAuth, "Bearer host-sender-secret");
});

test("a slow relay times out, returns dropped, and is never retried", async () => {
  let calls = 0;
  const sender = createPushSender({
    origin: "https://relay.example.com",
    authToken: "host-sender-secret",
    timeoutMs: 25,
    fetch: (_input, init) => {
      calls += 1;
      return new Promise<Response>((_resolve, reject) => {
        init?.signal?.addEventListener("abort", () => reject(new Error("aborted")));
      });
    },
    env: {},
    signal: new AbortController().signal,
  });
  const outcome = await sender.send(SAMPLE_REQ);
  assert.equal(outcome, "dropped");
  assert.equal(calls, 1);
});

test("AIDEN_PUSH=0, empty origin, and missing auth token send nothing", async () => {
  let calls = 0;
  const disabled = createPushSender({
    origin: "https://relay.example.com",
    authToken: "host-sender-secret",
    fetch: async () => {
      calls += 1;
      return new Response("", { status: 200 });
    },
    env: { AIDEN_PUSH: "0" },
    signal: new AbortController().signal,
  });
  assert.equal(await disabled.send(SAMPLE_REQ), "dropped");

  const unconfigured = createPushSender({
    origin: "",
    authToken: "host-sender-secret",
    fetch: async () => {
      calls += 1;
      return new Response("", { status: 200 });
    },
    env: {},
    signal: new AbortController().signal,
  });
  assert.equal(unconfigured.isConfigured?.(), false);
  assert.equal(await unconfigured.send(SAMPLE_REQ), "dropped");

  const missingToken = createPushSender({
    origin: "https://relay.example.com",
    fetch: async () => {
      calls += 1;
      return new Response("", { status: 200 });
    },
    env: {},
    signal: new AbortController().signal,
  });
  assert.equal(missingToken.isConfigured?.(), false);
  assert.equal(await missingToken.send(SAMPLE_REQ), "dropped");
  assert.equal(calls, 0);
});

test("maps 410 to gone and other non-2xx statuses to dropped", async () => {
  const statuses = [410, 429, 502];
  const sender = createPushSender({
    origin: "https://relay.example.com",
    fetch: async () => new Response("", { status: statuses.shift()! }),
    env: { AIDEN_PUSH_RELAY_TOKEN: "env-sender-secret" },
    signal: new AbortController().signal,
  });
  assert.equal(sender.isConfigured?.(), true);
  assert.equal(await sender.send(SAMPLE_REQ), "gone");
  assert.equal(await sender.send(SAMPLE_REQ), "dropped");
  assert.equal(await sender.send(SAMPLE_REQ), "dropped");
});
