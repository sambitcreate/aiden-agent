import assert from "node:assert/strict";
import test from "node:test";

import { parseWranglerDeployUrl, parseWranglerPreviewUrl } from "./parse-wrangler-preview-url.mjs";

test("extracts the primary preview URL from Wrangler NDJSON output", () => {
  const ndjson = [
    JSON.stringify({ type: "wrangler-session", version: 1, wrangler_version: "4.176.0" }),
    JSON.stringify({
      type: "preview",
      version: 1,
      worker_name: "aiden-website",
      preview_id: "prv_123",
      preview_name: "pr-42",
      preview_slug: "pr-42",
      preview_urls: ["https://pr-42-aiden-website.example.workers.dev"],
      deployment_id: "dep_456",
      deployment_urls: ["https://dep-456-aiden-website.example.workers.dev"],
    }),
  ].join("\n");

  assert.equal(parseWranglerPreviewUrl(ndjson), "https://pr-42-aiden-website.example.workers.dev");
});

test("falls back to deployment_urls when preview_urls is absent", () => {
  const ndjson = JSON.stringify({
    type: "preview",
    version: 1,
    worker_name: "aiden-website",
    deployment_urls: ["https://dep-789-aiden-website.example.workers.dev"],
  });

  assert.equal(
    parseWranglerPreviewUrl(ndjson),
    "https://dep-789-aiden-website.example.workers.dev",
  );
});

test("rejects empty, malformed, or URL-less Wrangler output", () => {
  assert.throws(() => parseWranglerPreviewUrl(""), /empty/u);
  assert.throws(() => parseWranglerPreviewUrl("not-json\n"), /Invalid JSON/u);
  assert.throws(
    () =>
      parseWranglerPreviewUrl(
        JSON.stringify({ type: "preview", version: 1, preview_urls: [], deployment_urls: [] }),
      ),
    /No preview URL/u,
  );
  assert.throws(
    () =>
      parseWranglerPreviewUrl(
        JSON.stringify({
          type: "preview",
          version: 1,
          preview_urls: ["http://insecure.example.com"],
        }),
      ),
    /No preview URL/u,
  );
});

test("extracts workers.dev URL during staging deploy and prefers custom domain after cutover", () => {
  const stagingNdjson = JSON.stringify({
    type: "deploy",
    version: 1,
    worker_name: "aiden-website",
    targets: ["https://aiden-website.example.workers.dev"],
  });
  assert.equal(parseWranglerDeployUrl(stagingNdjson), "https://aiden-website.example.workers.dev");

  const cutoverNdjson = JSON.stringify({
    type: "deploy",
    version: 1,
    worker_name: "aiden-website",
    targets: ["https://aiden-website.example.workers.dev", "chatwithaiden.com (custom domain)"],
  });
  assert.equal(parseWranglerDeployUrl(cutoverNdjson), "https://chatwithaiden.com");

  assert.throws(
    () => parseWranglerDeployUrl(JSON.stringify({ type: "deploy", version: 1, targets: [] })),
    /No deployment URL/u,
  );
});
