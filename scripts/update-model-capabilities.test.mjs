import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { updateModelCapabilities, writeSnapshot } from "./update-model-capabilities.mjs";

function capabilitySnapshot() {
  return {
    openai: {
      models: {
        "openai/example": {
          name: "Example",
          canonical_model_id: "openai/example",
          cost: { input: 1.25, output: 10, cache_read: 0.125, cache_write: 0 },
          limit: { context: 128_000, output: 16_000 },
        },
      },
    },
  };
}

test("the models.dev updater uses the fixed endpoint and atomically replaces the snapshot", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-"));
  const destination = path.join(root, "resources", "model-capabilities.json");
  const requests = [];
  const logs = [];
  try {
    const snapshot = capabilitySnapshot();
    const result = await updateModelCapabilities({
      destination,
      fetch: async (input, init) => {
        requests.push({ input: String(input), init });
        return new Response(JSON.stringify(snapshot), {
          headers: { "content-type": "application/json" },
        });
      },
      log: (message) => logs.push(message),
    });

    assert.deepEqual(result, snapshot);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].input, "https://models.dev/api.json");
    assert.deepEqual(requests[0].init?.headers, { accept: "application/json" });
    assert.equal(requests[0].init?.method, "GET");
    assert.equal(requests[0].init?.redirect, "error");
    assert.equal(requests[0].init?.credentials, "omit");
    assert.equal(requests[0].init?.referrerPolicy, "no-referrer");
    assert.ok(requests[0].init?.signal instanceof AbortSignal);
    assert.deepEqual(JSON.parse(await readFile(destination, "utf8")), snapshot);
    assert.deepEqual(await readdir(path.dirname(destination)), ["model-capabilities.json"]);
    assert.match(logs[0], /1 providers/u);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a refresh deadline preserves the prior snapshot", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-timeout-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    await writeFile(destination, "prior snapshot\n", "utf8");
    await assert.rejects(
      updateModelCapabilities({
        destination,
        timeoutMs: 10,
        fetch: async () => new Promise(() => undefined),
        log: () => undefined,
      }),
      /release refresh deadline/u,
    );
    assert.equal(await readFile(destination, "utf8"), "prior snapshot\n");
    assert.deepEqual(await readdir(root), ["model-capabilities.json"]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("malformed model fields cannot replace a known-good snapshot", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-invalid-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    await writeFile(destination, "prior snapshot\n", "utf8");
    await assert.rejects(
      updateModelCapabilities({
        destination,
        fetch: async () =>
          new Response(
            JSON.stringify({
              openai: {
                models: {
                  broken: { name: "Broken", modalities: { input: { length: 1 } } },
                },
              },
            }),
          ),
        log: () => undefined,
      }),
      /modalities\.input must be a string array/u,
    );
    assert.equal(await readFile(destination, "utf8"), "prior snapshot\n");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("pretty-print expansion cannot replace a bounded known-good snapshot", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-expanded-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    await writeFile(destination, "prior snapshot\n", "utf8");
    const snapshot = capabilitySnapshot();
    snapshot.openai.unknown = {
      rows: Array.from({ length: 20 }, () => ({ nested: { value: "x" } })),
    };
    const compactBytes = Buffer.byteLength(JSON.stringify(snapshot), "utf8");
    const prettyBytes = Buffer.byteLength(`${JSON.stringify(snapshot, null, 2)}\n`, "utf8");
    assert.ok(prettyBytes > compactBytes);

    await assert.rejects(
      writeSnapshot(snapshot, destination, compactBytes),
      /exceeds the packaged snapshot byte limit/u,
    );
    assert.equal(await readFile(destination, "utf8"), "prior snapshot\n");
    assert.deepEqual(await readdir(root), ["model-capabilities.json"]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a throwing diagnostic cannot report a committed snapshot as failed", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-log-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    const snapshot = capabilitySnapshot();
    await assert.doesNotReject(
      updateModelCapabilities({
        destination,
        fetch: async () => new Response(JSON.stringify(snapshot)),
        log: () => {
          throw new Error("stdout closed");
        },
      }),
    );
    assert.deepEqual(JSON.parse(await readFile(destination, "utf8")), snapshot);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a failed atomic rename removes its temporary snapshot", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-rename-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    await mkdir(destination);
    await assert.rejects(
      updateModelCapabilities({
        destination,
        fetch: async () => new Response(JSON.stringify(capabilitySnapshot())),
        log: () => undefined,
      }),
    );
    assert.deepEqual(await readdir(root), ["model-capabilities.json"]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("transient HTTP 503, 429, and timeout errors are retried with bounded backoff", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-retry-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    await writeFile(destination, "prior snapshot\n", "utf8");
    const snapshot = capabilitySnapshot();
    const sleeps = [];
    let attempts = 0;
    const result = await updateModelCapabilities({
      destination,
      maxAttempts: 4,
      retryDelayMs: 50,
      sleep: async (ms) => {
        sleeps.push(ms);
      },
      fetch: async () => {
        attempts += 1;
        if (attempts === 1)
          return new Response("unavailable", { status: 503, statusText: "Service Unavailable" });
        if (attempts === 2)
          return new Response("slow down", { status: 429, statusText: "Too Many Requests" });
        if (attempts === 3) return new Promise(() => undefined);
        return new Response(JSON.stringify(snapshot), {
          headers: { "content-type": "application/json" },
        });
      },
      timeoutMs: 10,
      log: () => undefined,
    });
    assert.equal(attempts, 4);
    assert.deepEqual(sleeps, [50, 100, 200]);
    assert.deepEqual(result, snapshot);
    assert.deepEqual(JSON.parse(await readFile(destination, "utf8")), snapshot);

    // Terminal HTTP 503 failure stops after maxAttempts and preserves the prior snapshot.
    await writeFile(destination, "kept snapshot\n", "utf8");
    let terminalAttempts = 0;
    const terminalSleeps = [];
    await assert.rejects(
      updateModelCapabilities({
        destination,
        maxAttempts: 3,
        retryDelayMs: 25,
        sleep: async (ms) => {
          terminalSleeps.push(ms);
        },
        fetch: async () => {
          terminalAttempts += 1;
          return new Response("upstream down", { status: 503, statusText: "Service Unavailable" });
        },
        log: () => undefined,
      }),
      /503 Service Unavailable/u,
    );
    assert.equal(terminalAttempts, 3);
    assert.deepEqual(terminalSleeps, [25, 50]);
    assert.equal(await readFile(destination, "utf8"), "kept snapshot\n");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("invalid responses and non-retryable HTTP errors fail immediately without retrying", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-no-retry-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    await writeFile(destination, "prior snapshot\n", "utf8");
    for (const [label, responseFactory, pattern] of [
      ["malformed JSON", () => new Response("{not-json"), /malformed JSON/u],
      [
        "HTTP 404",
        () => new Response("not found", { status: 404, statusText: "Not Found" }),
        /404 Not Found/u,
      ],
      [
        "invalid schema",
        () => new Response(JSON.stringify({ openai: { models: { bad: { name: "" } } } })),
        /must have a name/u,
      ],
    ]) {
      let attempts = 0;
      await assert.rejects(
        updateModelCapabilities({
          destination,
          maxAttempts: 3,
          retryDelayMs: 1,
          sleep: async () => {
            throw new Error(`unexpected retry sleep for ${label}`);
          },
          fetch: async () => {
            attempts += 1;
            return responseFactory();
          },
          log: () => undefined,
        }),
        pattern,
        label,
      );
      assert.equal(attempts, 1, label);
      assert.equal(await readFile(destination, "utf8"), "prior snapshot\n");
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("refreshing against an upstream fixture without gpt-6.2-sol or gpt-6.2-astra preserves curated 1,050,000 context limits", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-model-capabilities-curated-"));
  const destination = path.join(root, "model-capabilities.json");
  try {
    const committed = JSON.parse(
      await readFile(new URL("../resources/model-capabilities.json", import.meta.url), "utf8"),
    );
    const prior = {
      openai: {
        models: {
          "gpt-6.2-sol": committed.openai.models["gpt-6.2-sol"],
          "gpt-6.2-astra": committed.openai.models["gpt-6.2-astra"],
        },
      },
      azure: {
        models: {
          "gpt-6.2-sol": committed.azure.models["gpt-6.2-sol"],
          "gpt-6.2-astra": committed.azure.models["gpt-6.2-astra"],
        },
      },
    };
    await writeFile(destination, `${JSON.stringify(prior, null, 2)}\n`, "utf8");

    const upstreamWithoutCurated = {
      openai: {
        models: {
          "gpt-5": {
            name: "GPT-5",
            limit: { context: 400_000, output: 128_000 },
          },
        },
      },
      azure: {
        models: {
          "gpt-5": {
            name: "GPT-5",
            limit: { context: 400_000, output: 128_000 },
          },
        },
      },
    };

    const result = await updateModelCapabilities({
      destination,
      fetch: async () => new Response(JSON.stringify(upstreamWithoutCurated)),
      log: () => undefined,
    });

    for (const providerId of ["openai", "azure"]) {
      assert.equal(result[providerId].models["gpt-6.2-sol"]?.limit?.context, 1_050_000, providerId);
      assert.equal(
        result[providerId].models["gpt-6.2-astra"]?.limit?.context,
        1_050_000,
        providerId,
      );
      assert.equal(result[providerId].models["gpt-5"]?.limit?.context, 400_000, providerId);
    }

    const written = JSON.parse(await readFile(destination, "utf8"));
    assert.equal(written.openai.models["gpt-6.2-sol"]?.limit?.context, 1_050_000);
    assert.equal(written.openai.models["gpt-6.2-astra"]?.limit?.context, 1_050_000);
    assert.equal(written.azure.models["gpt-6.2-sol"]?.limit?.context, 1_050_000);
    assert.equal(written.azure.models["gpt-6.2-astra"]?.limit?.context, 1_050_000);

    // When upstream explicitly publishes gpt-6.2-sol, upstream takes precedence;
    // when upstream omits an entire provider (azure), curated entries are still preserved
    // without carrying over non-curated models.
    const upstreamWithSol = {
      openai: {
        models: {
          "gpt-6.2-sol": {
            name: "GPT-6.2 Sol Upstream",
            limit: { context: 2_000_000, output: 128_000 },
          },
        },
      },
    };
    const updated = await updateModelCapabilities({
      destination,
      fetch: async () => new Response(JSON.stringify(upstreamWithSol)),
      log: () => undefined,
    });
    assert.equal(updated.openai.models["gpt-6.2-sol"]?.name, "GPT-6.2 Sol Upstream");
    assert.equal(updated.openai.models["gpt-6.2-sol"]?.limit?.context, 2_000_000);
    assert.equal(updated.openai.models["gpt-6.2-astra"]?.limit?.context, 1_050_000);
    assert.equal(updated.azure?.models?.["gpt-6.2-sol"]?.limit?.context, 1_050_000);
    assert.equal(updated.azure?.models?.["gpt-6.2-astra"]?.limit?.context, 1_050_000);
    assert.equal(updated.azure?.models?.["gpt-5"], undefined);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
