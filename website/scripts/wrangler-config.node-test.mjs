import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

function parseJsonc(raw, fileName) {
  const { config, error } = ts.parseConfigFileTextToJson(fileName, raw);
  assert.equal(error, undefined, error && ts.flattenDiagnosticMessageText(error.messageText, "\n"));
  return config;
}

test("website wrangler.jsonc configures Static Assets and Worker Previews", () => {
  const raw = readFileSync(new URL("../wrangler.jsonc", import.meta.url), "utf8");
  const config = parseJsonc(raw, "wrangler.jsonc");

  assert.equal(config.name, "aiden-website");
  assert.equal(config.preview_urls, true);
  assert.equal(typeof config.previews, "object");
  assert.notEqual(config.previews, null);
  assert.deepEqual(config.assets, {
    directory: "./dist",
    html_handling: "drop-trailing-slash",
    not_found_handling: "404-page",
  });
});

test("public/_headers scopes immutable caching strictly to fingerprinted JS and CSS assets", () => {
  const headers = readFileSync(new URL("../public/_headers", import.meta.url), "utf8");

  assert.match(headers, /^\/\*\n[\s\S]*Content-Security-Policy:/mu);
  assert.match(
    headers,
    /^\/assets\/\*\.js\n  Cache-Control: public, max-age=31536000, immutable$/mu,
  );
  assert.match(
    headers,
    /^\/assets\/\*\.css\n  Cache-Control: public, max-age=31536000, immutable$/mu,
  );
  assert.doesNotMatch(headers, /^\/assets\/\*\s*$/mu);
  assert.doesNotMatch(headers, /^\/\*\.html\s*$/mu);
});

test("download-redirect wrangler.jsonc routes download.chatwithaiden.com/*", () => {
  const raw = readFileSync(
    new URL("../cloudflare/download-redirect/wrangler.jsonc", import.meta.url),
    "utf8",
  );
  const config = parseJsonc(raw, "cloudflare/download-redirect/wrangler.jsonc");

  assert.equal(config.name, "aiden-agent-download-redirect");
  assert.equal(config.workers_dev, false);
  assert.deepEqual(config.routes, [
    {
      pattern: "download.chatwithaiden.com/*",
      zone_name: "chatwithaiden.com",
    },
  ]);
});
