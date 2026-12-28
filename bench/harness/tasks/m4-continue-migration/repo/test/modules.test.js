import { test } from "node:test";
import assert from "node:assert/strict";
import { createConfig } from "../src/config.js";
import { authSettings } from "../src/auth.js";
import { dbUrl } from "../src/db.js";
import { cacheOptions } from "../src/cache.js";
import { mailerFrom, mailerEnabled } from "../src/mailer.js";
import { metricsPrefix } from "../src/metrics.js";

const cfg = createConfig({
  auth: { issuer: "me" },
  db: { name: "app" },
  metrics: { prefix: "svc" },
});

test("auth", () => assert.deepEqual(authSettings(cfg), { issuer: "me", ttl: 3600 }));
test("db", () => assert.equal(dbUrl(cfg), "postgres://localhost:5432/app"));
test("cache", () => assert.equal(cacheOptions(cfg).size, 100));
test("mailer", () => {
  assert.equal(mailerFrom(cfg), "noreply@example.com");
  assert.equal(mailerEnabled(cfg), false);
});
test("metrics", () => assert.equal(metricsPrefix(cfg), "svc."));
