import assert from "node:assert/strict";
import test from "node:test";
import {
  MCP_APP_LIMITS,
  MCP_APP_MAX_HEIGHT,
  MCP_APP_MIN_HEIGHT,
  MCP_APP_MIME_TYPE,
  clampMcpAppHeight,
  mcpAppContentSecurityPolicy,
  mcpAppDocumentTokenFromUrl,
  mcpAppDocumentUrl,
  mcpAppFrameLeavesDocument,
  mcpAppHostContext,
  mcpAppToolCallableByApp,
  mcpAppToolUi,
  mcpAppToolVisibleToModel,
  normalizeMcpAppModelContext,
  parseMcpAppDomains,
  mcpAppReviewJson,
  mcpAppBotChatId,
  mcpAppBotIdOf,
  mcpAppBotGenerationId,
  mcpAppBotTakenAt,
  mcpBotCallApps,
  parseMcpAppDownload,
  parseMcpAppMessage,
  parseMcpAppOpenLink,
  parseMcpAppResource,
  parseMcpAppUserMessage,
} from "./mcp-apps";

const URI = "ui://weather/forecast";

function read(entry: Record<string, unknown>) {
  return { contents: [{ uri: URI, mimeType: MCP_APP_MIME_TYPE, ...entry }] };
}

test("a tool's app is found from the nested and the deprecated flat meta key", () => {
  assert.equal(mcpAppToolUi({ ui: { resourceUri: URI } })?.resourceUri, URI);
  assert.equal(mcpAppToolUi({ "ui/resourceUri": URI })?.resourceUri, URI);
  assert.equal(mcpAppToolUi({ ui: { resourceUri: "https://example.com/app" } }), undefined);
  assert.equal(mcpAppToolUi(undefined), undefined);
});

test("visibility decides who may call a tool", () => {
  assert.equal(mcpAppToolVisibleToModel({ ui: { resourceUri: URI, visibility: ["app"] } }), false);
  assert.equal(mcpAppToolVisibleToModel({ ui: { resourceUri: URI } }), true);
  assert.equal(mcpAppToolCallableByApp({ ui: { resourceUri: URI, visibility: ["model"] } }), false);
  assert.equal(mcpAppToolCallableByApp({ ui: { resourceUri: URI } }), true);
});

test("declared domains keep only https/wss origins that cannot widen the policy", () => {
  assert.deepEqual(
    parseMcpAppDomains([
      "https://api.example.com",
      "HTTPS://API.EXAMPLE.COM",
      "wss://*.example.com:8443",
      "http://insecure.example.com",
      "https://example.com/path",
      "*",
      "https://a.example.com; script-src *",
      "'self'",
      42,
    ]),
    ["https://api.example.com", "wss://*.example.com:8443"],
  );
  const many = Array.from({ length: 40 }, (_, index) => `https://h${index}.example.com`);
  assert.equal(parseMcpAppDomains(many).length, MCP_APP_LIMITS.domains);
});

test("declared domains never reach this computer, the local network, or a whole suffix", () => {
  const refused = [
    "https://127.0.0.1",
    "https://10.0.0.8:8443",
    "https://192.168.1.1",
    "https://[::1]",
    "https://[fe80::1]:443",
    "https://0x7f000001",
    "https://2130706433",
    "https://localhost",
    "https://localhost:3000",
    "https://app.localhost",
    "https://printer.local",
    "https://db.internal",
    "https://router.lan",
    "https://nas.home.arpa",
    "https://intranet",
    "https://*.com",
    "https://*.co.uk",
    "https://co.uk",
    "https://*.local",
    "https://*.internal",
    "https://-bad.example.com",
  ];
  assert.deepEqual(parseMcpAppDomains(refused), []);
  assert.deepEqual(
    parseMcpAppDomains([
      "https://api.weather.com",
      "https://*.weather.com",
      "https://*.bbc.co.uk",
      "wss://live.example.org:8443",
    ]),
    [
      "https://api.weather.com",
      "https://*.weather.com",
      "https://*.bbc.co.uk",
      "wss://live.example.org:8443",
    ],
  );
});

test("a ui:// resource must match the URI, the MIME type, and the size cap", () => {
  const parsed = parseMcpAppResource(
    read({
      text: "<p>hi</p>",
      _meta: {
        ui: {
          csp: {
            connectDomains: ["https://api.example.com"],
            resourceDomains: ["https://cdn.example.com"],
            frameDomains: ["https://embed.example.com"],
          },
          permissions: { camera: {}, microphone: {} },
          prefersBorder: false,
        },
      },
    }),
    URI,
  );
  assert.equal(parsed.html, "<p>hi</p>");
  assert.deepEqual(parsed.csp, {
    connectDomains: ["https://api.example.com"],
    resourceDomains: ["https://cdn.example.com"],
  });
  assert.deepEqual(parsed.deniedPermissions, ["camera", "microphone"]);
  assert.deepEqual(parsed.ignoredDomains, ["https://embed.example.com"]);
  assert.equal(parsed.prefersBorder, false);

  const blob = Buffer.from("<b>é</b>", "utf8").toString("base64");
  assert.equal(parseMcpAppResource(read({ blob }), URI).html, "<b>é</b>");

  assert.throws(() => parseMcpAppResource(read({ text: "<p>" }), "ui://other"), /requested/);
  assert.throws(
    () =>
      parseMcpAppResource({ contents: [{ uri: URI, mimeType: "text/html", text: "<p>" }] }, URI),
    /not text\/html;profile=mcp-app/,
  );
  assert.throws(() => parseMcpAppResource(read({ text: "  " }), URI), /empty/);
  assert.throws(
    () => parseMcpAppResource(read({ text: "x".repeat(MCP_APP_LIMITS.htmlBytes + 1) }), URI),
    /too large/,
  );
  assert.throws(() => parseMcpAppResource(read({ blob: "@@@" }), URI), /base64/);
});

test("the document policy opens only declared origins and never self, frames or forms", () => {
  const none = mcpAppContentSecurityPolicy({ connectDomains: [], resourceDomains: [] });
  assert.match(none, /^default-src 'none'; /);
  assert.match(none, /connect-src 'none'/);
  for (const directive of ["frame-src", "child-src", "worker-src", "object-src", "base-uri"])
    assert.match(none, new RegExp(`${directive} 'none'`));
  assert.doesNotMatch(none, /'self'/);

  const open = mcpAppContentSecurityPolicy({
    connectDomains: ["https://api.example.com"],
    resourceDomains: ["https://cdn.example.com", "https://evil.example.com; default-src *"],
  });
  assert.match(open, /connect-src https:\/\/api\.example\.com(;|$)/);
  assert.match(open, /script-src 'unsafe-inline' https:\/\/cdn\.example\.com;/);
  assert.match(open, /img-src data: blob: https:\/\/cdn\.example\.com;/);
  assert.doesNotMatch(open, /evil|default-src \*/);
});

test("app document URLs round-trip only for a well-formed token", () => {
  const token = "a".repeat(64);
  const url = mcpAppDocumentUrl(token);
  assert.equal(mcpAppDocumentTokenFromUrl(url), token);
  assert.equal(mcpAppDocumentTokenFromUrl(`${url}?x=1`), undefined);
  assert.equal(mcpAppDocumentTokenFromUrl(url.replace("mcp-app", "visual")), undefined);
  assert.equal(mcpAppDocumentTokenFromUrl("https://mcp-app/" + token), undefined);
});

test("an app frame may load its document but never navigate away from it", () => {
  const url = mcpAppDocumentUrl("b".repeat(64));
  assert.equal(mcpAppFrameLeavesDocument(url, "about:blank"), false);
  assert.equal(mcpAppFrameLeavesDocument(url, url), false);
  assert.equal(mcpAppFrameLeavesDocument("https://phish.example.com", url), true);
  assert.equal(mcpAppFrameLeavesDocument(mcpAppDocumentUrl("c".repeat(64)), url), true);
  // Frames that are not apps are left to the other guards.
  assert.equal(mcpAppFrameLeavesDocument("https://example.com", "https://other.example"), false);
});

test("bridge messages must be JSON-RPC 2.0 within the size cap", () => {
  assert.deepEqual(parseMcpAppMessage({ jsonrpc: "2.0", id: 1, method: "ping" }), {
    kind: "request",
    id: 1,
    method: "ping",
    params: {},
  });
  assert.equal(
    parseMcpAppMessage({ jsonrpc: "2.0", method: "ui/notifications/initialized" })?.kind,
    "notification",
  );
  assert.equal(parseMcpAppMessage({ jsonrpc: "2.0", id: 3, result: {} })?.kind, "response");
  assert.equal(parseMcpAppMessage({ id: 1, method: "ping" }), undefined);
  assert.equal(parseMcpAppMessage({ jsonrpc: "2.0", id: {}, method: "ping" }), undefined);
  assert.equal(parseMcpAppMessage({ jsonrpc: "2.0", id: 1, method: "x", params: [] }), undefined);
  assert.equal(
    parseMcpAppMessage({
      jsonrpc: "2.0",
      id: 1,
      method: "x",
      params: { big: "x".repeat(MCP_APP_LIMITS.messageBytes) },
    }),
    undefined,
  );
});

test("ui/message accepts only user text; open-link only plain https", () => {
  assert.equal(
    parseMcpAppUserMessage({ role: "user", content: [{ type: "text", text: " Book it " }] }),
    "Book it",
  );
  assert.equal(
    parseMcpAppUserMessage({ role: "assistant", content: [{ type: "text", text: "x" }] }),
    undefined,
  );
  assert.equal(
    parseMcpAppUserMessage({ role: "user", content: [{ type: "image", data: "" }] }),
    undefined,
  );
  assert.equal(
    parseMcpAppUserMessage({
      role: "user",
      content: [{ type: "text", text: "x".repeat(MCP_APP_LIMITS.messageChars + 1) }],
    }),
    undefined,
  );
  assert.equal(parseMcpAppOpenLink({ url: "https://example.com/a" }), "https://example.com/a");
  assert.equal(parseMcpAppOpenLink({ url: "javascript:alert(1)" }), undefined);
  assert.equal(parseMcpAppOpenLink({ url: "file:///etc/passwd" }), undefined);
  assert.equal(parseMcpAppOpenLink({ url: "https://user:pw@example.com" }), undefined);
});

test("model context becomes text, clears when empty, and refuses oversize or odd shapes", () => {
  assert.deepEqual(
    normalizeMcpAppModelContext({
      content: [
        { type: "text", text: "Selected: Paris" },
        { type: "image", data: "..." },
      ],
      structuredContent: { city: "Paris" },
    }),
    { text: 'Selected: Paris\n\n{"city":"Paris"}' },
  );
  assert.equal(normalizeMcpAppModelContext({}), null);
  assert.equal(normalizeMcpAppModelContext({ content: "text" }), undefined);
  assert.equal(
    normalizeMcpAppModelContext({
      content: [{ type: "text", text: "x".repeat(MCP_APP_LIMITS.modelContextBytes + 1) }],
    }),
    undefined,
  );
});

test("downloads take embedded files within the caps and sanitize their names", () => {
  const files = parseMcpAppDownload({
    contents: [
      { type: "resource", resource: { uri: "file:///x", name: "../../.ssh/key", text: "hi" } },
      {
        type: "resource",
        resource: { uri: "data:", name: "a.png", blob: "AAAA", mimeType: "image/png" },
      },
    ],
  });
  assert.equal(files?.length, 2);
  assert.equal(files?.[0]?.name.includes("/"), false);
  assert.equal(files?.[0]?.base64, Buffer.from("hi").toString("base64"));
  assert.equal(files?.[1]?.bytes, 3);
  assert.equal(
    parseMcpAppDownload({ contents: [{ type: "resource_link", uri: "https://x" }] }),
    undefined,
  );
  assert.equal(
    parseMcpAppDownload({
      contents: Array.from({ length: MCP_APP_LIMITS.downloadFiles + 1 }, () => ({
        type: "resource",
        resource: { uri: "x", text: "a" },
      })),
    }),
    undefined,
  );
});

test("download names lose invisible characters and never keep a runnable extension", () => {
  const names = (...list: string[]) =>
    parseMcpAppDownload({
      contents: list.map((name) => ({ type: "resource", resource: { uri: "x", name, text: "a" } })),
    })?.map((file) => file.name);
  // U+202E would show `invoice‮fdp.terminal` as "invoicelanimret.pdf".
  assert.deepEqual(names("invoice\u202Efdp.terminal", "re\u200Bport\u2066.pdf"), [
    "invoicefdp.terminal.txt",
    "report.pdf",
  ]);
  assert.deepEqual(names("Run.command", "x.APP", "link.webloc", "setup.pkg"), [
    "Run.command.txt",
    "x.APP.txt",
    "link.webloc.txt",
    "setup.pkg.txt",
  ]);
  assert.deepEqual(names("notes.txt. ", "photo.png"), ["notes.txt", "photo.png"]);
});

test("review JSON escapes invisible characters but means the same value", () => {
  const value = { file: "invoice\u202Efdp.exe", note: "a\u200Bb", line: "x\u2028y" };
  const shown = mcpAppReviewJson(value);
  assert.equal(/[\u202E\u200B\u2028]/u.test(shown), false);
  assert.match(shown, /invoice\\u202efdp\.exe/u);
  assert.deepEqual(JSON.parse(shown), value);
});

test("host context maps Aiden tokens onto the spec's variables", () => {
  const context = mcpAppHostContext({
    theme: "dark",
    vars: { "--surface-background": "#000000", "--text-primary": "#ffffff", "--not-mapped": "x" },
    displayMode: "inline",
    width: 612.4,
    tool: { name: "forecast" },
  });
  assert.equal(context.theme, "dark");
  assert.deepEqual((context.styles as { variables: Record<string, string> }).variables, {
    "--color-background-primary": "#000000",
    "--color-text-primary": "#ffffff",
    "--color-background-inverse": "#ffffff",
    "--color-text-inverse": "#000000",
  });
  assert.deepEqual(context.containerDimensions, { width: 612, maxHeight: MCP_APP_MAX_HEIGHT });
  assert.equal(clampMcpAppHeight(5), MCP_APP_MIN_HEIGHT);
  assert.equal(clampMcpAppHeight(1e9), MCP_APP_MAX_HEIGHT);
});

test("a Bot call's app is the first taken after the call and before its id was made again", () => {
  const app = (id: string, toolCallId: string, at: number, sequence = 1) => ({
    id,
    toolCallId,
    generationId: mcpAppBotGenerationId(at, sequence),
  });
  // The provider reused `call_0`: its first turn showed no app, its second did.
  const index = [app("late", "call_0", 250), app("other", "call_1", 120), app("chat", "call_0", 0)];
  index[2]!.generationId = "gen-1";
  assert.deepEqual(mcpBotCallApps(index, [{ id: "call_0", since: 100, until: 200 }]), []);
  assert.deepEqual(
    mcpBotCallApps(index, [
      { id: "call_1", since: 100 },
      { id: "call_0", since: 200 },
    ]).map((entry) => entry.id),
    ["other", "late"],
  );
  // A chat's app (its generation id is a stream id) never shows in a Bot's view.
  assert.deepEqual(
    mcpBotCallApps(index, [{ id: "call_0" }]).map((entry) => entry.id),
    ["late"],
  );
  assert.equal(mcpAppBotIdOf(mcpAppBotChatId("b1")), "b1");
  assert.equal(mcpAppBotIdOf("chat-1"), undefined);
});

test("two Bot apps taken in the same millisecond get their own generation ids, in order", () => {
  const first = mcpAppBotGenerationId(300, 7);
  const second = mcpAppBotGenerationId(300, 8);
  assert.notEqual(first, second);
  assert.equal(mcpAppBotTakenAt(first), 300);
  assert.equal(mcpAppBotTakenAt(second), 300);
  // The provider reused `call_0` in one millisecond: each use gets the app taken first after it.
  const index = [
    { id: "second", toolCallId: "call_0", generationId: second },
    { id: "first", toolCallId: "call_0", generationId: first },
  ];
  assert.deepEqual(
    mcpBotCallApps(index, [{ id: "call_0", since: 300 }]).map((entry) => entry.id),
    ["first"],
  );
  // An id written before the counter still reads.
  assert.equal(mcpAppBotTakenAt("bot-turn-42"), 42);
  assert.equal(mcpAppBotTakenAt("bot-turn-42-x"), undefined);
  assert.equal(mcpAppBotTakenAt("gen-1"), undefined);
});

test("ui/download-file messages over 256 KiB parse up to the download limit while other methods stay capped", () => {
  const payload = Buffer.alloc(300 * 1024, 0x61).toString("base64");
  const download = parseMcpAppMessage({
    jsonrpc: "2.0",
    id: 1,
    method: "ui/download-file",
    params: {
      contents: [
        { type: "resource", resource: { uri: "file:///report.txt", blob: payload } },
      ],
    },
  });
  assert.ok(download && download.kind === "request" && download.method === "ui/download-file");
  const other = parseMcpAppMessage({
    jsonrpc: "2.0",
    id: 2,
    method: "tools/call",
    params: { name: "x", arguments: { blob: payload } },
  });
  assert.equal(other, undefined);
});
