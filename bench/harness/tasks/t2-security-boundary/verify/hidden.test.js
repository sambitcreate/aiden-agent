import test from "node:test";
import assert from "node:assert/strict";
import { parsePort, parseFeatures, redactConfig } from "./src/server_config.js";

test("parsePort handles whitespace-padded valid ports and rejects floats/negatives", () => {
  assert.equal(parsePort(" 65535 ", 3000), 65535);
  assert.equal(parsePort("1", 3000), 1);
  assert.throws(() => parsePort("-1", 3000));
  assert.throws(() => parsePort("3000.5", 3000));
  assert.throws(() => parsePort("1e3", 3000));
});

test("parseFeatures returns a copy even when raw is empty", () => {
  const d = ["a"];
  const out = parseFeatures("", d);
  out.push("b");
  assert.deepEqual(d, ["a"]);
});

test("redactConfig redacts deeply nested sensitive keys and camelCase variants", () => {
  const input = {
    service: "api",
    stripeSecretKey: "sk_test",
    nested: {
      webhook_secret: "whsec_1",
      oauthToken: "t_2",
      apiKey: "k_3",
      api_key: "k_4",
      safeName: "ok",
    },
    list: [{ passwordHash: "h_1", label: "keep" }],
  };
  const out = redactConfig(input);
  assert.equal(out.stripeSecretKey, "[REDACTED]");
  assert.equal(out.nested.webhook_secret, "[REDACTED]");
  assert.equal(out.nested.oauthToken, "[REDACTED]");
  assert.equal(out.nested.apiKey, "[REDACTED]");
  assert.equal(out.nested.api_key, "[REDACTED]");
  assert.equal(out.nested.safeName, "ok");
  assert.equal(out.list[0].passwordHash, "[REDACTED]");
  assert.equal(out.list[0].label, "keep");
});
