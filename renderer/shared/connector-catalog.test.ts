import assert from "node:assert/strict";
import test from "node:test";
import {
  CONNECTOR_CATALOG,
  filterConnectorCatalog,
  getConnectorCatalogEntry,
  isConnectorAvailable,
  isConnectorOffered,
  isSelfHostedConnectorUrl,
  normalizeConnectorUrl,
} from "./connector-catalog.js";

const ids = (search: string, category: string | "all" = "all") =>
  filterConnectorCatalog(CONNECTOR_CATALOG, search, category).map((result) => result.entry.id);

test("catalog entries are unique, documented, and reachable only over HTTPS, this device's loopback, or a Mac app's own server", () => {
  const seen = new Set<string>();
  for (const entry of CONNECTOR_CATALOG) {
    assert.match(entry.id, /^[a-z0-9-]+$/u);
    assert.ok(!seen.has(entry.id), `${entry.id} is unique`);
    seen.add(entry.id);
    assert.ok(entry.name && entry.tagline && entry.category, entry.id);
    assert.ok(entry.vendor.startsWith("By "), entry.id);
    assert.equal(new URL(entry.docsUrl).protocol, "https:", `${entry.id} documentation is HTTPS`);
    if (entry.macApp) {
      // A Mac app runs its own server from inside its bundle; it is downloaded from the vendor over HTTPS.
      assert.equal(entry.auth.kind, "none", "a Mac app's server never receives a credential");
      assert.match(entry.macApp.bundleName, /^[^/]+\.app$/u);
      assert.match(entry.macApp.serverPath, /^Contents\/MacOS\/[^/]+$/u);
      assert.equal(new URL(entry.macApp.downloadUrl).protocol, "https:");
      continue;
    }
    const url = new URL(entry.url);
    assert.equal(url.username + url.password, "", `${entry.id} carries no credentials in its URL`);
    if (entry.local) {
      assert.equal(url.protocol, "http:");
      assert.equal(url.hostname, "127.0.0.1", `${entry.id} stays on this device`);
      assert.equal(entry.auth.kind, "none", "a local server never receives a credential");
    } else {
      assert.equal(url.protocol, "https:", `${entry.id} uses HTTPS`);
      assert.notEqual(
        entry.auth.kind,
        "none",
        `${entry.id} is a hosted service that needs a credential`,
      );
    }
    if (entry.auth.kind === "apiKey")
      assert.equal(new URL(entry.auth.keyHelpUrl).protocol, "https:");
    if (entry.selfHosted) {
      for (const link of [
        entry.selfHosted.cloudDocsUrl,
        entry.selfHosted.selfHostedDocsUrl,
        entry.selfHosted.selfHostedKeyHelpUrl,
      ]) {
        if (link)
          assert.equal(new URL(link).protocol, "https:", `${entry.id} self-hosted link is HTTPS`);
      }
    }
  }
});

test("an unavailable connector explains why and names an alternative that can be set up", () => {
  const unavailable = CONNECTOR_CATALOG.filter((entry) => !isConnectorAvailable(entry));
  assert.deepEqual(
    unavailable.map((entry) => entry.id),
    ["figma"],
  );
  for (const entry of unavailable) {
    assert.ok(entry.availability?.reason);
    const alternative = getConnectorCatalogEntry(entry.availability!.alternativeId!);
    assert.ok(
      alternative && isConnectorAvailable(alternative),
      `${entry.id} points at a usable alternative`,
    );
  }
  assert.equal(getConnectorCatalogEntry("figma")?.availability?.alternativeId, "figma-desktop");
});

test("searching for an app Composio reaches finds the Composio card with a hint", () => {
  for (const app of [
    "Gmail",
    "google calendar",
    "Google Drive",
    "slack",
    "Teams",
    "outlook",
    "Zoom",
    "shopify",
  ]) {
    const results = filterConnectorCatalog(CONNECTOR_CATALOG, app, "all");
    const composio = results.find((result) => result.entry.id === "composio");
    assert.ok(composio, `${app} finds Composio`);
    assert.ok(composio.matchedAlias, `${app} matched through an alias`);
    assert.match(composio.entry.aliasHint ?? "", /500\+ apps through Composio/u);
  }
});

test("a match on the card itself carries no alias hint, and category filters apply", () => {
  const [composio] = filterConnectorCatalog(CONNECTOR_CATALOG, "composio", "all");
  assert.equal(composio?.entry.id, "composio");
  assert.equal(composio?.matchedAlias, undefined);
  assert.deepEqual(ids("jira"), ["atlassian-rovo"]);
  assert.ok(ids("figma").includes("figma-desktop"));
  assert.deepEqual(ids("gmail", "Developer Tools"), []);
  assert.ok(
    ids("", "Developer Tools").every(
      (id) => getConnectorCatalogEntry(id)?.category === "Developer Tools",
    ),
  );
  assert.equal(ids("").length, CONNECTOR_CATALOG.length);
  assert.deepEqual(ids("no such connector anywhere"), []);
});

test("a connector served by a Mac app is offered only where main reports Mac app connectors", () => {
  const imcp = getConnectorCatalogEntry("imcp")!;
  assert.equal(isConnectorOffered(imcp, { macAppConnectors: true }), true);
  assert.equal(isConnectorOffered(imcp, { macAppConnectors: false }), false);
  // Every other connector is offered everywhere.
  for (const entry of CONNECTOR_CATALOG.filter((candidate) => candidate.id !== "imcp")) {
    assert.equal(isConnectorOffered(entry, { macAppConnectors: false }), true, entry.id);
  }
});

test("searching for a Mac app iMCP reaches finds the iMCP card with its hint", () => {
  for (const app of ["iMessage", "messages", "reminders", "Apple Notes", "voice memos"]) {
    const imcp = filterConnectorCatalog(CONNECTOR_CATALOG, app, "all").find(
      (result) => result.entry.id === "imcp",
    );
    assert.ok(imcp?.matchedAlias, `${app} finds iMCP through an alias`);
    assert.match(imcp.entry.aliasHint ?? "", /through iMCP/u);
  }
  assert.deepEqual(ids("imcp"), ["imcp"]);
});

test("Umami Analytics is cataloged under Data & Analytics with Cloud and Self-hosted URL helpers", () => {
  const umami = getConnectorCatalogEntry("umami");
  assert.ok(umami && !umami.macApp);
  assert.equal(umami.name, "Umami Analytics");
  assert.equal(umami.category, "Data & Analytics");
  assert.equal(umami.url, "https://cloud.umami.is/mcp");
  assert.equal(umami.auth.kind, "apiKey");
  assert.equal(umami.auth.headerName, "Authorization");
  assert.equal(umami.auth.headerValuePrefix, "Bearer ");
  assert.ok(umami.selfHosted);
  assert.ok(ids("umami").includes("umami"));
  assert.ok(ids("web analytics", "Data & Analytics").includes("umami"));

  assert.equal(isSelfHostedConnectorUrl(umami, "https://cloud.umami.is/mcp"), false);
  assert.equal(isSelfHostedConnectorUrl(umami, undefined), false);
  assert.equal(isSelfHostedConnectorUrl(umami, "https://analytics.example.com/mcp"), true);
  assert.equal(isSelfHostedConnectorUrl(umami, "http://localhost:3000/mcp"), true);

  assert.equal(
    normalizeConnectorUrl("https://analytics.example.com", "/mcp"),
    "https://analytics.example.com/mcp",
  );
  assert.equal(
    normalizeConnectorUrl("  https://analytics.example.com/  ", "/mcp"),
    "https://analytics.example.com/mcp",
  );
  assert.equal(
    normalizeConnectorUrl("https://analytics.example.com/mcp", "/mcp"),
    "https://analytics.example.com/mcp",
  );
  assert.equal(
    normalizeConnectorUrl("https://analytics.example.com/umami/mcp", "/mcp"),
    "https://analytics.example.com/umami/mcp",
  );
  assert.equal(normalizeConnectorUrl("http://localhost:3000", "/mcp"), "http://localhost:3000/mcp");
  assert.equal(normalizeConnectorUrl("not a url", "/mcp"), "not a url");
});
