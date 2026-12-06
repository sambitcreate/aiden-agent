import assert from "node:assert/strict";
import test from "node:test";
import { LiveSessionBus, type LiveSessionTransport } from "./live-session-bus.js";

function transport(log: unknown[]): LiveSessionTransport {
  return {
    toolResult: async (sessionId, requestId, response) => {
      log.push({ sessionId, requestId, response });
      return true;
    },
    note: async (sessionId, text) => {
      log.push({ sessionId, note: text });
      return true;
    },
  };
}

test("a tool request runs the registered handler and reports its result for that session", async () => {
  const bus = new LiveSessionBus();
  const log: unknown[] = [];
  bus.setSession("s1", transport(log));
  bus.registerTool("read_open_chat", (args) => ({ ok: true, echo: args.limit }));
  await bus.runToolRequest({
    sessionId: "s1",
    requestId: "r1",
    name: "read_open_chat",
    args: { limit: 3 },
  });
  assert.deepEqual(log, [{ sessionId: "s1", requestId: "r1", response: { ok: true, echo: 3 } }]);
});

test("a missing or throwing handler answers with a fixed error", async () => {
  const bus = new LiveSessionBus();
  const log: Array<{ response: { error: { code: string } } }> = [];
  bus.setSession("s1", transport(log));
  await bus.runToolRequest({ sessionId: "s1", requestId: "r1", name: "nope", args: {} });
  bus.registerTool("boom", () => {
    throw new Error("private detail");
  });
  await bus.runToolRequest({ sessionId: "s1", requestId: "r2", name: "boom", args: {} });
  assert.deepEqual(
    log.map((entry) => entry.response.error.code),
    ["tool_unavailable", "tool_failed"],
  );
  assert.doesNotMatch(JSON.stringify(log), /private detail/u);
});

test("a request for another session sends nothing; one cancelled before it commits answers cancelled at once", async () => {
  const bus = new LiveSessionBus();
  const log: Array<{ requestId?: string; response?: { ok?: unknown; error?: { code: string } } }> =
    [];
  bus.setSession("s1", transport(log));
  await bus.runToolRequest({ sessionId: "old", requestId: "r1", name: "x", args: {} });
  assert.equal(log.length, 0);
  let release!: () => void;
  let sawAbort = false;
  bus.registerTool(
    "slow",
    (_args, context) =>
      new Promise((resolve) => {
        release = () => {
          sawAbort = context.signal.aborted;
          resolve({ ok: true });
        };
      }),
  );
  const running = bus.runToolRequest({ sessionId: "s1", requestId: "r2", name: "slow", args: {} });
  bus.cancelToolRequest("s1", "r2");
  await Promise.resolve();
  assert.deepEqual(
    log.map((entry) => entry.response?.error?.code),
    ["cancelled"],
  );
  release();
  await running;
  assert.equal(sawAbort, true);
  assert.equal(log.length, 1, "the handler's later result is not reported");
});

test("a cancel after the handler committed still reports what really happened", async () => {
  const bus = new LiveSessionBus();
  const log: Array<{ requestId?: string; response?: Record<string, unknown> }> = [];
  bus.setSession("s1", transport(log));
  let finish!: () => void;
  bus.registerTool("send", (_args, context) => {
    if (context.signal.aborted) return { ok: false };
    context.commit();
    return new Promise((resolve) => {
      finish = () => resolve({ ok: true, status: "sent", aborted: context.signal.aborted });
    });
  });
  const running = bus.runToolRequest({ sessionId: "s1", requestId: "r1", name: "send", args: {} });
  await Promise.resolve();
  bus.cancelToolRequest("s1", "r1");
  assert.deepEqual(log, [], "nothing until the send settles");
  finish();
  await running;
  assert.deepEqual(log, [
    { sessionId: "s1", requestId: "r1", response: { ok: true, status: "sent", aborted: true } },
  ]);
});

test("unregistering keeps a newer registration of the same tool", () => {
  const bus = new LiveSessionBus();
  const first = bus.registerTool("t", () => ({ ok: 1 }));
  bus.registerTool("t", () => ({ ok: 2 }));
  first();
  assert.equal(bus.hasTool("t"), true);
});

test("voice inputs get rising ids and reach every listener; notes need a session", async () => {
  const bus = new LiveSessionBus();
  const heard: Array<{ id: number; text: string }> = [];
  bus.onVoiceInput((input) => heard.push(input));
  bus.publishVoiceInput("allow");
  bus.publishVoiceInput("bye");
  assert.deepEqual(
    heard.map((input) => input.text),
    ["allow", "bye"],
  );
  assert.ok(heard[1]!.id > heard[0]!.id);
  assert.equal(bus.latestVoiceInputId(), heard[1]!.id);
  assert.equal(await bus.note("It finished."), false);
  const log: unknown[] = [];
  bus.setSession("s1", transport(log));
  assert.equal(await bus.note("It finished."), true);
  assert.deepEqual(log, [{ sessionId: "s1", note: "It finished." }]);
});

test("tool requests wait for lazy host registration instead of failing tool_unavailable", async () => {
  const bus = new LiveSessionBus();
  const log: Array<{ sessionId: string; requestId: string; response: Record<string, unknown> }> =
    [];
  bus.setSession("s1", transport(log));
  const releaseHost = bus.beginToolHostLoad();

  // First request arrives before the lazy tool host has mounted and registered its tool.
  const firstRequest = bus.runToolRequest({
    sessionId: "s1",
    requestId: "r1",
    name: "read_open_chat",
    args: { limit: 5 },
  });
  await Promise.resolve();
  assert.equal(log.length, 0, "request waits while tool host is loading");

  // Lazy host mounts and registers the tool — queued request executes immediately.
  bus.registerTool("read_open_chat", (args) => ({ ok: true, limit: args.limit }));
  await firstRequest;
  assert.deepEqual(log, [{ sessionId: "s1", requestId: "r1", response: { ok: true, limit: 5 } }]);

  // A tool that never gets registered reports tool_unavailable once host load finishes.
  const missingRequest = bus.runToolRequest({
    sessionId: "s1",
    requestId: "r2",
    name: "nonexistent_tool",
    args: {},
  });
  await Promise.resolve();
  assert.equal(log.length, 1);
  releaseHost();
  await missingRequest;
  assert.equal(log.length, 2);
  assert.deepEqual(log[1], {
    sessionId: "s1",
    requestId: "r2",
    response: {
      ok: false,
      error: { code: "tool_unavailable", message: "That part of Aiden is not open right now." },
    },
  });
});

test("queued tool requests during lazy host load are dropped cleanly if the session changes", async () => {
  const bus = new LiveSessionBus();
  const log: unknown[] = [];
  let executed = 0;
  bus.setSession("s1", transport(log));
  const releaseHost = bus.beginToolHostLoad();

  const staleRequest = bus.runToolRequest({
    sessionId: "s1",
    requestId: "r1",
    name: "read_open_chat",
    args: {},
  });
  await Promise.resolve();

  // Session switches before host finishes loading.
  bus.setSession("s2", transport(log));
  bus.registerTool("read_open_chat", () => {
    executed += 1;
    return { ok: true };
  });
  releaseHost();
  await staleRequest;

  assert.equal(executed, 0, "stale-session request must never invoke the handler");
  assert.equal(log.length, 0, "stale-session request must not report a result");
});
