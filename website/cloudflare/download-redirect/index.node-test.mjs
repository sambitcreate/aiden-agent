import assert from "node:assert/strict";
import test from "node:test";

import { CANONICAL_DMG_URL, handleDownloadRedirect } from "./index.mjs";

for (const pathname of ["/", "/Aiden-Agent-Beta.dmg", "/Aiden-Agent-Beta-arm64.dmg"]) {
  test(`redirects GET ${pathname} to the stable GitHub release alias`, async () => {
    const response = handleDownloadRedirect(
      new Request(`https://download.chatwithaiden.com${pathname}`),
    );

    assert.equal(response.status, 307);
    assert.equal(response.headers.get("location"), CANONICAL_DMG_URL);
    assert.equal(response.headers.get("cache-control"), "no-store");
    assert.equal(await response.text(), "");
  });
}

test("preserves HEAD while redirecting the legacy DMG", async () => {
  const response = handleDownloadRedirect(
    new Request("https://download.chatwithaiden.com/Aiden-Agent-Beta.dmg", {
      method: "HEAD",
    }),
  );

  assert.equal(response.status, 307);
  assert.equal(response.headers.get("location"), CANONICAL_DMG_URL);
  assert.equal(await response.text(), "");
});

test("rejects methods that should not reach the release host", async () => {
  const response = handleDownloadRedirect(
    new Request("https://download.chatwithaiden.com/Aiden-Agent-Beta.dmg", {
      method: "POST",
    }),
  );

  assert.equal(response.status, 405);
  assert.equal(response.headers.get("allow"), "GET, HEAD");
  assert.equal(await response.text(), "Method Not Allowed");
});

test("does not turn unknown legacy paths into release downloads", async () => {
  const response = handleDownloadRedirect(
    new Request("https://download.chatwithaiden.com/private.txt"),
  );

  assert.equal(response.status, 404);
  assert.equal(response.headers.get("location"), null);
});

test("returns 404 for HEAD requests to unknown paths and case-mismatched paths", async () => {
  for (const url of [
    "https://download.chatwithaiden.com/unknown.dmg",
    "https://download.chatwithaiden.com/aiden-agent-beta.dmg",
  ]) {
    const response = handleDownloadRedirect(new Request(url, { method: "HEAD" }));
    assert.equal(response.status, 404);
    assert.equal(response.headers.get("location"), null);
    assert.equal(response.headers.get("cache-control"), "no-store");
  }
});

test("redirects known paths even when query parameters are present", () => {
  const response = handleDownloadRedirect(
    new Request("https://download.chatwithaiden.com/Aiden-Agent-Beta.dmg?ref=docs"),
  );

  assert.equal(response.status, 307);
  assert.equal(response.headers.get("location"), CANONICAL_DMG_URL);
});

test("rejects PUT and DELETE with 405 Method Not Allowed", () => {
  for (const method of ["PUT", "DELETE"]) {
    const response = handleDownloadRedirect(
      new Request("https://download.chatwithaiden.com/Aiden-Agent-Beta.dmg", { method }),
    );
    assert.equal(response.status, 405);
    assert.equal(response.headers.get("allow"), "GET, HEAD");
  }
});
