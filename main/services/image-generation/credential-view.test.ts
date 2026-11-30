import assert from "node:assert/strict";
import test from "node:test";
import { createImageCredentialView } from "./credential-view.js";
import { MemoryCredentialStore } from "./test-support.js";

test("the image view cannot see or change chat credentials including Google and OpenAI", async () => {
  const base = new MemoryCredentialStore({
    openrouter: { type: "api_key", key: "sk-or-chat-key" },
    replicate: { type: "api_key", key: "r8-chat-namespace" },
    google: { type: "api_key", key: "AIzaSy-chat-google-key" },
    openai: { type: "api_key", key: "sk-chat-openai-key" },
    "aiden-internal:tts-api-key": { type: "api_key", key: "tts" },
  });
  const view = createImageCredentialView(base);

  assert.equal(await view.read("openrouter"), undefined);
  assert.equal(await view.read("replicate"), undefined);
  assert.equal(await view.read("google"), undefined);
  assert.equal(await view.read("openai"), undefined);
  assert.deepEqual(await view.list(), []);

  await view.modify("openrouter", async () => ({ type: "api_key", key: "sk-or-image-key" }));
  await view.modify("google", async () => ({ type: "api_key", key: "AIzaSy-image-google-key" }));
  await view.modify("openai", async () => ({ type: "api_key", key: "sk-image-openai-key" }));
  assert.deepEqual(base.entries.get("openrouter"), { type: "api_key", key: "sk-or-chat-key" });
  assert.deepEqual(base.entries.get("google"), { type: "api_key", key: "AIzaSy-chat-google-key" });
  assert.deepEqual(base.entries.get("openai"), { type: "api_key", key: "sk-chat-openai-key" });
  assert.deepEqual(await view.read("google"), { type: "api_key", key: "AIzaSy-image-google-key" });
  assert.deepEqual(await view.read("openai"), { type: "api_key", key: "sk-image-openai-key" });
  assert.deepEqual(await view.list(), [
    { providerId: "openrouter", type: "api_key" },
    { providerId: "google", type: "api_key" },
    { providerId: "openai", type: "api_key" },
  ]);

  await view.delete("openrouter");
  await view.delete("google");
  await view.delete("openai");
  assert.equal(await view.read("google"), undefined);
  assert.equal(await view.read("openai"), undefined);
  assert.deepEqual(base.entries.get("google"), { type: "api_key", key: "AIzaSy-chat-google-key" });
  assert.deepEqual(base.entries.get("openai"), { type: "api_key", key: "sk-chat-openai-key" });
  assert.ok(base.touched.every((id) => id.startsWith("aiden-internal:image-gen:")));
});

test("the view has no slot for ids outside the five image providers", async () => {
  const base = new MemoryCredentialStore({
    "aiden-internal:image-gen:anthropic": { type: "api_key", key: "planted" },
  });
  const view = createImageCredentialView(base);

  assert.equal(await view.read("anthropic"), undefined);
  assert.equal(await view.read("../openrouter"), undefined);
  assert.deepEqual(await view.list(), []);
  await assert.rejects(view.modify("anthropic", async () => ({ type: "api_key", key: "x" })), /no credential slot/u);
  await assert.rejects(view.delete("tts"), /no credential slot/u);
  assert.equal(base.entries.size, 1);
});
