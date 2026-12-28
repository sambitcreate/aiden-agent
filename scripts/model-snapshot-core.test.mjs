import assert from "node:assert/strict";
import test from "node:test";
import { parseModelCatalog } from "../main/services/models-catalog-core.ts";
import { validateModelsDevSnapshot } from "./model-snapshot-core.mjs";

test("models.dev capability snapshots require at least one provider model", () => {
  const snapshot = {
    openai: {
      models: {
        "openai/example": {
          name: "Example",
          limit: { context: 128_000, output: 16_000 },
        },
      },
    },
  };
  assert.equal(validateModelsDevSnapshot(snapshot), snapshot);
  assert.throws(() => validateModelsDevSnapshot([]), /unexpected payload/u);
  assert.throws(() => validateModelsDevSnapshot({}), /empty catalog/u);
  assert.throws(() => validateModelsDevSnapshot({ openai: { models: {} } }), /empty catalog/u);
  assert.throws(
    () =>
      validateModelsDevSnapshot({
        openai: {
          models: {
            broken: {
              name: "Broken",
              modalities: { input: { length: 1 } },
            },
          },
        },
      }),
    /modalities\.input must be a string array/u,
  );
  assert.throws(
    () =>
      validateModelsDevSnapshot({
        openai: {
          models: {
            broken: { name: "Broken", limit: { context: "many" } },
          },
        },
      }),
    /limit\.context must be a non-negative number/u,
  );
});

test("release and runtime models.dev validators accept the same payload corpus", () => {
  const corpus = [
    {
      openai: {
        models: {
          example: {
            name: "Example",
            attachment: true,
            modalities: { input: ["text", "image"], output: ["text"] },
            limit: { context: 128_000, input: 100_000, output: 16_000 },
            cost: {
              input: 2,
              output: 10,
              cache_read: 0.1,
              cache_write: 2.5,
              tiers: [
                {
                  input: 4,
                  output: 15,
                  cache_read: 0.2,
                  cache_write: 5,
                  tier: { type: "context", size: 64_000 },
                },
              ],
            },
          },
        },
      },
    },
    { openai: { models: { "": { name: "Empty ID" } } } },
    { openai: { models: { example: { name: "" } } } },
    { openai: { models: { example: { name: "Example", description: 42 } } } },
    { openai: { models: { example: { name: "Example", family: false } } } },
    { openai: { models: { example: { name: "Example", tool_call: "yes" } } } },
    { openai: { models: { example: { name: "Example", modalities: { input: [1] } } } } },
    { openai: { models: { example: { name: "Example", limit: { context: -1 } } } } },
    {
      openai: { models: { example: { name: "Example", limit: { context: 128_000, input: -1 } } } },
    },
    {
      openai: {
        models: { example: { name: "Example", limit: { context: 128_000, input: "100k" } } },
      },
    },
    {
      openai: { models: { example: { name: "Example", limit: { context: 99_000_000_000 } } } },
    },
    { openai: { models: { example: { name: "Example", cost: { tiers: "invalid" } } } } },
    { openai: { models: { example: { name: "Example", cost: { tiers: [null] } } } } },
    {
      openai: {
        models: {
          example: {
            name: "Example",
            cost: { tiers: [{ input: 2, tier: { type: "", size: 272_000 } }] },
          },
        },
      },
    },
    {
      openai: {
        models: {
          example: {
            name: "Example",
            cost: { tiers: [{ input: 2, tier: { type: "context", size: "272k" } }] },
          },
        },
      },
    },
    {
      openai: {
        models: {
          example: {
            name: "Example",
            cost: { tiers: [{ input: 2, tier: { type: "context", size: -1 } }] },
          },
        },
      },
    },
    {
      openai: {
        models: {
          example: {
            name: "Example",
            cost: { tiers: [{ output: -2, tier: { type: "context", size: 272_000 } }] },
          },
        },
      },
    },
    { openai: { models: { ["x".repeat(513)]: { name: "Oversized identity" } } } },
    { openai: {} },
    {},
    [],
  ];

  for (const payload of corpus) {
    let releaseAccepted = true;
    let runtimeAccepted = true;
    try {
      validateModelsDevSnapshot(payload);
    } catch {
      releaseAccepted = false;
    }
    try {
      parseModelCatalog(payload);
    } catch {
      runtimeAccepted = false;
    }
    assert.equal(runtimeAccepted, releaseAccepted, JSON.stringify(payload));
  }
});
