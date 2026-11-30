import assert from "node:assert/strict";
import test from "node:test";
import type { ImageGenerationState } from "../../renderer/shared/image-generation/types.js";
import {
  registerImageGenerationHandlersWithDeps,
  type ImageGenerationHandlerRuntime,
} from "./image-generation-core.js";

const ALL_CHANNELS = [
  "imageGeneration:state",
  "imageGeneration:setKey",
  "imageGeneration:removeKey",
  "imageGeneration:setModelEnabled",
  "imageGeneration:setModelsEnabled",
  "imageGeneration:setDefaultModel",
  "imageGeneration:addCustomModel",
  "imageGeneration:removeCustomModel",
  "imageGeneration:fetchModels",
] as const;

const EMPTY_STATE: ImageGenerationState = {
  providers: [],
  models: [],
  defaultModel: null,
};

function harness(trustedEvent: object) {
  const handlers = new Map<string, (event: object, input: unknown) => Promise<unknown>>();
  const runtimeCalls: string[] = [];
  const runtime: ImageGenerationHandlerRuntime = {
    getState: async () => {
      runtimeCalls.push("getState");
      return EMPTY_STATE;
    },
    setKey: async (provider) => {
      runtimeCalls.push(`setKey:${provider}`);
      return EMPTY_STATE;
    },
    removeKey: async (provider) => {
      runtimeCalls.push(`removeKey:${provider}`);
      return EMPTY_STATE;
    },
    setModelEnabled: async (provider, id, enabled) => {
      runtimeCalls.push(`setModelEnabled:${provider}:${id}:${enabled}`);
      return EMPTY_STATE;
    },
    setModelsEnabled: async (changes) => {
      runtimeCalls.push(`setModelsEnabled:${changes.length}`);
      return EMPTY_STATE;
    },
    setDefaultModel: async (ref) => {
      runtimeCalls.push(`setDefaultModel:${ref ? `${ref.provider}:${ref.id}` : "null"}`);
      return EMPTY_STATE;
    },
    addCustomModel: async (request) => {
      runtimeCalls.push(`addCustomModel:${request.provider}:${request.id}`);
      return EMPTY_STATE;
    },
    removeCustomModel: async (ref) => {
      runtimeCalls.push(`removeCustomModel:${ref.provider}:${ref.id}`);
      return EMPTY_STATE;
    },
    fetchModels: async (provider) => {
      runtimeCalls.push(`fetchModels:${provider}`);
      return EMPTY_STATE;
    },
  };

  registerImageGenerationHandlersWithDeps<object>({
    handle: (channel, handler) => {
      handlers.set(channel, handler);
    },
    requireSender: (event) => {
      if (event !== trustedEvent) {
        throw new Error("Image Generation settings require the active application window.");
      }
    },
    runtime,
  });

  return { handlers, runtimeCalls };
}

test("all 9 imageGeneration:* channels reject untrusted senders before reaching the runtime", async () => {
  const trusted = { sender: "main-window" };
  const untrusted = { sender: "foreign-frame" };
  const { handlers, runtimeCalls } = harness(trusted);

  assert.deepEqual([...handlers.keys()].sort(), [...ALL_CHANNELS].sort());

  const sampleInputs: Record<(typeof ALL_CHANNELS)[number], unknown> = {
    "imageGeneration:state": undefined,
    "imageGeneration:setKey": { provider: "google", key: "AIzaSyValidKey1234" },
    "imageGeneration:removeKey": { provider: "openai" },
    "imageGeneration:setModelEnabled": { provider: "google", id: "gemini-2.5-flash-image", enabled: false },
    "imageGeneration:setModelsEnabled": {
      changes: [{ provider: "openai", id: "gpt-image-1", enabled: false }],
    },
    "imageGeneration:setDefaultModel": { provider: "openai", id: "gpt-image-1" },
    "imageGeneration:addCustomModel": { provider: "google", id: "gemini-2.5-flash-image" },
    "imageGeneration:removeCustomModel": { provider: "google", id: "gemini-2.5-flash-image" },
    "imageGeneration:fetchModels": { provider: "openai" },
  };

  for (const channel of ALL_CHANNELS) {
    const handler = handlers.get(channel)!;
    await assert.rejects(
      handler(untrusted, sampleInputs[channel]),
      /active application window/u,
      channel,
    );
  }
  assert.deepEqual(runtimeCalls, [], "no runtime method may execute for untrusted senders");
});

test("trusted senders invoke every imageGeneration:* channel including google and openai", async () => {
  const trusted = { sender: "main-window" };
  const { handlers, runtimeCalls } = harness(trusted);

  assert.deepEqual(await handlers.get("imageGeneration:state")!(trusted, undefined), EMPTY_STATE);
  assert.deepEqual(
    await handlers.get("imageGeneration:setKey")!(trusted, { provider: "google", key: "AIzaSyValidKey1234" }),
    { ok: true, state: EMPTY_STATE },
  );
  assert.deepEqual(
    await handlers.get("imageGeneration:fetchModels")!(trusted, { provider: "openai" }),
    { ok: true, state: EMPTY_STATE },
  );
  assert.deepEqual(
    await handlers.get("imageGeneration:addCustomModel")!(trusted, {
      provider: "google",
      id: "gemini-2.5-flash-image",
      acceptsReferenceImages: true,
    }),
    { ok: true, state: EMPTY_STATE },
  );
  assert.deepEqual(
    await handlers.get("imageGeneration:setDefaultModel")!(trusted, { provider: "openai", id: "gpt-image-1" }),
    { ok: true, state: EMPTY_STATE },
  );
  assert.deepEqual(
    await handlers.get("imageGeneration:removeKey")!(trusted, { provider: "google" }),
    { ok: true, state: EMPTY_STATE },
  );

  assert.deepEqual(runtimeCalls, [
    "getState",
    "setKey:google",
    "fetchModels:openai",
    "addCustomModel:google:gemini-2.5-flash-image",
    "setDefaultModel:openai:gpt-image-1",
    "removeKey:google",
  ]);
});
