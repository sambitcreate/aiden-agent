import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import test from "node:test";
import type { ElectronApplication, JSHandle } from "@playwright/test";
import {
  deferElectronEvaluatePayload,
  normalizeEvaluateSource,
  patchElectronEvaluate,
  runDeferredEvaluate,
  type DeferredEvaluatePayload,
} from "./electron-evaluate";

type InspectorResponse = {
  id: number;
  error?: { code: number; message: string };
  result?: { result?: { type?: string; value?: unknown }; exceptionDetails?: unknown };
};

async function withBusyNodeInspector(
  run: (
    send: (method: string, params: Record<string, unknown>) => Promise<InspectorResponse>,
  ) => Promise<void>,
): Promise<void> {
  const workload = `
    function work() {
      const end = Date.now() + 80;
      while (Date.now() < end) {
        const batch = [];
        for (let i = 0; i < 20000; i++) batch.push({ k: i, s: "startup-work-" + i });
      }
      setTimeout(work, 1);
    }
    work();
  `;
  const child = spawn(process.execPath, ["--inspect=0", "-e", workload], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  let ws: WebSocket | undefined;
  try {
    const wsUrl = await new Promise<string>((resolve, reject) => {
      let stderr = "";
      const onExit = (code: number | null, signal: NodeJS.Signals | null) =>
        reject(
          new Error(
            `Inspector child exited before listening (code=${code}, signal=${signal}): ${stderr}`,
          ),
        );
      child.once("exit", onExit);
      child.stderr.on("data", (chunk: Buffer) => {
        stderr += chunk.toString("utf8");
        const match = stderr.match(/Debugger listening on (ws:\/\/[^\s]+)/u);
        if (match) {
          child.off("exit", onExit);
          resolve(match[1]!);
        }
      });
    });

    ws = new WebSocket(wsUrl);
    let nextId = 1;
    const pending = new Map<number, (response: InspectorResponse) => void>();
    ws.onmessage = (event) => {
      const message = JSON.parse(String(event.data)) as InspectorResponse;
      const waiter = pending.get(message.id);
      if (waiter) {
        pending.delete(message.id);
        waiter(message);
      }
    };
    await new Promise<void>((resolve, reject) => {
      ws!.onopen = () => resolve();
      ws!.onerror = () => reject(new Error("Could not connect to Node inspector WebSocket."));
    });
    const send = (method: string, params: Record<string, unknown>) =>
      new Promise<InspectorResponse>((resolve) => {
        const id = nextId++;
        pending.set(id, resolve);
        ws!.send(JSON.stringify({ id, method, params }));
      });
    await send("Runtime.enable", {});
    await run(send);
  } finally {
    ws?.close();
    child.kill("SIGKILL");
  }
}

test("deferring through setImmediate prevents V8 inspector Promise-collected failures during busy JS turns", async () => {
  await withBusyNodeInspector(async (send) => {
    const receiver = await send("Runtime.evaluate", { expression: "({ tag: 'electron' })" });
    const objectId = (receiver.result?.result as { objectId?: string } | undefined)?.objectId;
    assert.ok(objectId, "expected a RemoteObject id for Runtime.callFunctionOn");

    let rawCollected = 0;
    for (let i = 0; i < 40; i++) {
      const response = await send("Runtime.callFunctionOn", {
        functionDeclaration: "function() { return undefined; }",
        objectId,
        returnByValue: true,
        awaitPromise: true,
      });
      if (response.error?.message.includes("Promise was collected")) rawCollected++;
    }
    assert.ok(
      rawCollected > 0,
      `expected raw Runtime.callFunctionOn(awaitPromise:true) to reproduce "Promise was collected" under busy JS allocations, got 0/40`,
    );

    const payload = deferElectronEvaluatePayload(
      (target: { tag: string }, width: number) => `${target.tag}:${width}`,
      [1280],
    );
    const deferredDeclaration = `function(payload) { return (${String(runDeferredEvaluate)})(this, payload); }`;
    let deferredCollected = 0;
    for (let i = 0; i < 40; i++) {
      const response = await send("Runtime.callFunctionOn", {
        functionDeclaration: deferredDeclaration,
        objectId,
        arguments: [{ value: payload }],
        returnByValue: true,
        awaitPromise: true,
      });
      if (response.error) {
        deferredCollected++;
        continue;
      }
      assert.equal(response.result?.result?.value, "electron:1280");
    }
    assert.equal(deferredCollected, 0);
  });
});

test("patchElectronEvaluate preserves sync, async, error, arg-arity, string, and JSHandle semantics", async () => {
  const electronStub = { label: "electron-stub" };
  let rawEvaluateCalls = 0;
  const makeFakeHandle = (value: unknown): JSHandle => {
    const handle = {
      evaluate: async (fn: (target: unknown, arg: unknown) => unknown, arg?: unknown) =>
        fn(value, arg),
      evaluateHandle: async (fn: (target: unknown, arg: unknown) => unknown, arg?: unknown) =>
        makeFakeHandle(await fn(value, arg)),
    };
    return handle as unknown as JSHandle;
  };
  const fakeApp = {
    evaluate: async (fn: (target: unknown, arg: unknown) => unknown, arg?: unknown) => {
      rawEvaluateCalls++;
      return fn(electronStub, arg);
    },
    evaluateHandle: async (fn: (target: unknown, arg: unknown) => unknown, arg?: unknown) =>
      makeFakeHandle(await fn(electronStub, arg)),
  } as unknown as ElectronApplication;

  const rawEvaluate = patchElectronEvaluate(fakeApp);

  // Sync value, undefined, and omitted vs explicit argument arity.
  assert.equal(
    await fakeApp.evaluate((e: unknown) => (e as typeof electronStub).label),
    "electron-stub",
  );
  assert.equal(await fakeApp.evaluate(() => undefined), undefined);
  assert.equal(
    await fakeApp.evaluate(function () {
      return arguments.length;
    }),
    1,
  );
  assert.equal(
    await fakeApp.evaluate(function (_e: unknown, _arg: unknown) {
      return arguments.length;
    }, undefined),
    2,
  );

  // Async function, object-method shorthand, and string expression.
  assert.equal(
    await fakeApp.evaluate(async (_e: unknown, n: number) => Promise.resolve(n * 2), 21),
    42,
  );
  const holder = {
    async compute(_e: unknown, x: number) {
      return x + 1;
    },
  };
  assert.equal(await fakeApp.evaluate(holder.compute, 9), 10);
  assert.equal(normalizeEvaluateSource("1 + 2").isFunction, false);
  assert.equal(await fakeApp.evaluate("1 + 2" as unknown as () => number), 3);

  // Sync throw and async rejection propagate cleanly.
  await assert.rejects(
    fakeApp.evaluate(() => {
      throw new Error("sync boom");
    }),
    /sync boom/u,
  );
  await assert.rejects(
    fakeApp.evaluate(async () => Promise.reject(new Error("async boom"))),
    /async boom/u,
  );

  // evaluateHandle returns a handle whose own evaluate/evaluateHandle also defer.
  const handle = await fakeApp.evaluateHandle(() => ({ count: 3 }));
  let sawDeferredPayload = false;
  const origRawHandle = (
    handle as unknown as { evaluate: (...args: unknown[]) => Promise<unknown> }
  ).evaluate;
  assert.equal(typeof origRawHandle, "function");
  assert.equal(
    await handle.evaluate((state: { count: number }, delta: number) => state.count + delta, 4),
    7,
  );
  const nested = await handle.evaluateHandle((state: { count: number }) => ({
    doubled: state.count * 2,
  }));
  assert.equal(await nested.evaluate((state: { doubled: number }) => state.doubled), 6);

  // The returned rawEvaluate stays unpatched (invokes callback synchronously without DeferredEvaluatePayload).
  const callsBeforeRaw = rawEvaluateCalls;
  await rawEvaluate((_e: unknown, arg?: unknown) => {
    sawDeferredPayload = Boolean(
      arg && typeof arg === "object" && "source" in (arg as DeferredEvaluatePayload),
    );
  });
  assert.equal(rawEvaluateCalls, callsBeforeRaw + 1);
  assert.equal(sawDeferredPayload, false);
});
