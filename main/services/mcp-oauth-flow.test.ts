// The real MCP OAuth provider and attended sign-in against a fake OAuth + MCP
// server on 127.0.0.1. The fake server's observed requests and its accept or
// reject verdicts are the oracle; the store is in memory but goes through the
// same JSON + parse round trip as the encrypted store, so a new provider
// reading it sees what Aiden sees after a restart.

import assert from "node:assert/strict";
import * as net from "node:net";
import test from "node:test";
import { authorizeMcp } from "@earendil-works/pi-mcp/oauth";
import { isBotConnectionReady } from "./bot-runtime-tools/suggest-connection.js";
import { createMcpClient, connectMcpClient } from "./mcp-client.js";
import { aidenLoopbackPorts } from "./loopback-ports.js";
import { mcpOAuthLoopbackHolder } from "./mcp-oauth-loopback.js";
import { McpOAuthCancelledError, McpOAuthOperationGate } from "./mcp-oauth-operation.js";
import {
  authorizeMcpServerWithRuntime,
  createBackgroundMcpOAuthProvider,
  makeMcpOAuthTransport,
  McpOAuthRefreshUnavailableError,
  McpOAuthSignInRequiredError,
  readMcpOAuthSignInState,
  type McpOAuthRuntime,
} from "./mcp-oauth-provider-core.js";
import { mcpOAuthBindingForServer } from "./mcp-oauth-identity.js";
import { mcpScopeTokens, parseMcpOAuthSession, type McpOAuthSession } from "./mcp-oauth-session.js";
import {
  startFakeOAuthServer,
  type FakeOAuthServer,
  type FakeOAuthServerOptions,
} from "./mcp-oauth-test-server.js";
import { getMcpPreset, serverFromPreset } from "./mcp-presets.js";
import { McpLiveStatusRegistry } from "./mcp-status-events.js";
import type { McpServer } from "./types.js";

/**
 * Pick an unbound loopback port below OS ephemeral ranges (Linux 32768+,
 * macOS/Windows 49152+) and outside WHATWG Fetch's bad-port list, so parallel
 * test servers using `listen(0)` cannot immediately reuse the port before the
 * unreachable-server assertion connects.
 */
async function unusedNonEphemeralPort(): Promise<number> {
  const min = 18_000;
  const span = 12_000;
  const start = min + Math.floor(Math.random() * span);
  for (let offset = 0; offset < 64; offset += 1) {
    const candidate = min + ((start - min + offset) % span);
    const available = await new Promise<boolean>((resolve) => {
      const server = net.createServer();
      server.once("error", () => resolve(false));
      server.listen(candidate, "127.0.0.1", () => {
        server.close(() => resolve(true));
      });
    });
    if (available) return candidate;
  }
  throw new Error("Could not find an unused non-ephemeral loopback port.");
}

/**
 * `atomic` adds the locked read-modify-write the CLI's shared store offers
 * (`McpOAuthSessionStore.update`); without it saves read, then write.
 */
function memoryStore(atomic = false) {
  const entries = new Map<string, string>();
  const store = {
    entries,
    async get(serverId: string): Promise<McpOAuthSession> {
      return parseMcpOAuthSession(JSON.parse(entries.get(serverId) ?? "{}"));
    },
    async set(
      serverId: string,
      session: McpOAuthSession,
      isCurrent: () => boolean = () => true,
    ): Promise<void> {
      if (!isCurrent())
        throw new Error("MCP OAuth credentials changed while this operation was in progress.");
      entries.set(serverId, JSON.stringify(session));
    },
    async clear(serverId: string): Promise<void> {
      entries.delete(serverId);
    },
  };
  if (!atomic) return store;
  return {
    ...store,
    async update(
      serverId: string,
      mutate: (current: McpOAuthSession) => McpOAuthSession | undefined,
      isCurrent: () => boolean = () => true,
    ): Promise<void> {
      if (!isCurrent())
        throw new Error("MCP OAuth credentials changed while this operation was in progress.");
      // Read, decide and write with no await in between: nothing interleaves.
      const next = mutate(parseMcpOAuthSession(JSON.parse(entries.get(serverId) ?? "{}")));
      if (next) entries.set(serverId, JSON.stringify(next));
    },
  };
}

async function setup(
  t: test.TestContext,
  options: FakeOAuthServerOptions = {},
  extra: { server?: Partial<McpServer>; clientMetadataUrl?: string; atomicStore?: boolean } = {},
) {
  const fake = await startFakeOAuthServer(options);
  t.after(() => fake.close());
  const store = memoryStore(extra.atomicStore);
  const status = new McpLiveStatusRegistry();
  const opened: URL[] = [];
  const pages: Promise<string>[] = [];
  const runtime: McpOAuthRuntime = {
    store,
    gate: new McpOAuthOperationGate(),
    status,
    // The browser: follow the consent page back to Aiden's loopback and keep
    // the page Aiden answers with. Never awaited by the flow.
    openBrowser: async (url) => {
      opened.push(new URL(url));
      const page = (async () => {
        const consent = await fetch(url, { redirect: "manual" });
        const location = consent.headers.get("location");
        if (!location) return `consent page ${consent.status}`;
        return (await fetch(location)).text();
      })();
      page.catch(() => undefined);
      pages.push(page);
    },
    log: { info: () => {}, warn: () => {}, error: () => {} },
    clientVersion: "0.0.0-test",
    // Port 0: the loopback binds a free port and names it in its redirect URI.
    loopback: { port: 0, redirectUri: "http://127.0.0.1:0/callback", timeoutMs: 10_000 },
    ...(extra.clientMetadataUrl ? { clientMetadataUrl: extra.clientMetadataUrl } : {}),
    publish: (_serverId, operation) => operation(),
  };
  const server: McpServer = {
    id: "custom-fake",
    name: "Fake",
    transport: "http",
    url: fake.serviceUrl,
    oauth: true,
    enabled: true,
    ...extra.server,
  };
  return {
    fake,
    store,
    status,
    runtime,
    server,
    opened,
    pages,
    authorize: (target: McpServer = server) => authorizeMcpServerWithRuntime(runtime, target),
    /** A chat-turn style connection: stored tokens only. */
    backgroundConnect: async (target: McpServer = server) => {
      const client = createMcpClient("background-test", "1");
      try {
        await connectMcpClient(
          client,
          makeMcpOAuthTransport(target, createBackgroundMcpOAuthProvider(runtime, target)),
          { timeoutMs: 10_000 },
        );
        return await client.listTools();
      } finally {
        await client.close().catch(() => undefined);
      }
    },
    session: () => store.get(server.id),
    signInState: (target: McpServer = server) => readMcpOAuthSignInState(store, server.id, target),
  };
}

function registrationAndTokenTraffic(fake: FakeOAuthServer) {
  return {
    registrations: fake.seen.registrations.length,
    tokenRequests: fake.seen.tokenRequests.length,
    authorizations: fake.seen.authorizations.length,
  };
}

test("a confidential-only server completes sign-in with the issued secret and refreshes after a restart", async (t) => {
  const h = await setup(t, {
    issueSecret: true,
    requireSecret: true,
    authMethods: ["client_secret_basic", "client_secret_post"],
  });
  assert.deepEqual(await h.authorize(), { authorized: true });
  assert.match(await h.pages[0], /Connected/u);
  const exchange = h.fake.seen.tokenRequests.find(
    (request) => request.grant === "authorization_code",
  )!;
  assert.equal(exchange.status, 200);
  assert.equal(exchange.presentedSecret, true);
  assert.equal(exchange.authMethod, "basic");
  const stored = await h.session();
  assert.equal(stored.clientInformation?.client_secret, "secret-1");
  assert.ok(stored.tokens?.refresh_token);

  // Restart: the access token expired; a background provider refreshes with the stored secret.
  h.fake.expireAccessTokens();
  assert.equal((await h.backgroundConnect()).length, 1);
  const refresh = h.fake.seen.tokenRequests.filter((request) => request.grant === "refresh_token");
  assert.deepEqual(
    refresh.map((request) => [request.status, request.presentedSecret]),
    [[200, true]],
  );
  assert.equal(h.fake.seen.registrations.length, 1, "the stored registration is reused");
  assert.notEqual((await h.session()).tokens?.access_token, stored.tokens?.access_token);
});

test("a public-only server registers a native Aiden Agent client and exchanges without a secret", async (t) => {
  const h = await setup(t, { authMethods: ["none"] });
  await h.authorize();
  const [registration] = h.fake.seen.registrations;
  assert.equal(registration.client_name, "Aiden Agent");
  assert.equal(registration.token_endpoint_auth_method, "none");
  assert.equal(registration.application_type, "native");
  assert.match(
    String((registration.redirect_uris as string[])[0]),
    /^http:\/\/127\.0\.0\.1:\d+\/callback$/u,
  );
  assert.equal(
    h.fake.seen.authorizations[0].searchParams.get("redirect_uri"),
    (registration.redirect_uris as string[])[0],
  );
  assert.deepEqual(
    h.fake.seen.tokenRequests.map((request) => [request.grant, request.authMethod, request.status]),
    [["authorization_code", "none", 200]],
  );
  assert.equal((await h.signInState()).authorized, true);
});

test("a server that supports client metadata documents gets Aiden's document URL instead of a registration", async (t) => {
  const documentUrl = "https://aiden.example/mcp/client-metadata.json";
  const h = await setup(t, { cimdClientId: documentUrl }, { clientMetadataUrl: documentUrl });
  await h.authorize();
  assert.equal(h.fake.seen.registrations.length, 0);
  assert.equal(h.fake.seen.authorizations[0].searchParams.get("client_id"), documentUrl);
  assert.equal(h.fake.seen.tokenRequests[0].clientId, documentUrl);
  const stored = await h.session();
  assert.ok(stored.tokens);
  // Background refresh identifies with the same document, still without registering.
  h.fake.expireAccessTokens();
  await h.backgroundConnect();
  assert.equal(h.fake.seen.registrations.length, 0);
  assert.deepEqual(
    h.fake.seen.tokenRequests
      .map((request) => [request.grant, request.clientId, request.status])
      .slice(-1)[0],
    ["refresh_token", documentUrl, 200],
  );
});

test("without document support the same configuration falls back to dynamic registration", async (t) => {
  const h = await setup(
    t,
    {},
    { clientMetadataUrl: "https://aiden.example/mcp/client-metadata.json" },
  );
  await h.authorize();
  assert.equal(h.fake.seen.registrations.length, 1);
  assert.equal(h.fake.seen.authorizations[0].searchParams.get("client_id"), "client-1");
});

test("a stale client_id sends the background connection to sign-in, and Authorize registers and stores a new client", async (t) => {
  const h = await setup(t);
  await h.authorize();
  h.fake.forgetClients();
  h.fake.expireAccessTokens();
  const before = registrationAndTokenTraffic(h.fake);
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  const refresh = h.fake.seen.tokenRequests.slice(-1)[0]!;
  assert.deepEqual([refresh.grant, refresh.error], ["refresh_token", "invalid_client"]);
  assert.equal(
    h.fake.seen.registrations.length,
    before.registrations,
    "a background connection never registers",
  );
  assert.equal(h.fake.seen.authorizations.length, before.authorizations);
  assert.equal(h.status.needsSignIn(h.server.id), true);
  const after = await h.signInState();
  assert.deepEqual(
    [after.authorized, after.needsSignIn, after.hasSession],
    [false, true, true],
    "needs sign-in is read from the store, so it survives a restart",
  );

  await h.authorize();
  assert.equal(h.fake.seen.registrations.length, 2);
  assert.equal(h.fake.seen.authorizations.slice(-1)[0]!.searchParams.get("client_id"), "client-2");
  assert.equal((await h.session()).clientInformation?.client_id, "client-2");
  assert.deepEqual(await h.signInState(), {
    authorized: true,
    needsSignIn: false,
    hasSession: true,
  });
  assert.equal(h.status.needsSignIn(h.server.id), false);
});

test("protected-resource metadata follows a same-origin redirect without the server's credentials", async (t) => {
  const h = await setup(
    t,
    { metadataRedirect: "same-origin" },
    { server: { headers: { "x-api-key": "service-secret" } } },
  );
  await h.authorize();
  const [original] = h.fake.requestsTo(/^\/\.well-known\/oauth-protected-resource/u);
  const [moved] = h.fake.requestsTo("/moved/oauth-protected-resource");
  assert.equal(
    original.headers["x-api-key"],
    "service-secret",
    "the configured header goes to the service origin",
  );
  assert.ok(moved, "the redirect was followed");
  assert.equal(
    moved.headers["x-api-key"],
    undefined,
    "a redirect hop never carries configured headers",
  );
  assert.equal(moved.headers.authorization, undefined);
  assert.ok((await h.session()).tokens);
});

test("a cross-origin protected-resource redirect is a discovery miss, so discovery falls back to the server's origin", async (t) => {
  const h = await setup(t, { metadataRedirect: "cross-origin" });
  await h.authorize();
  assert.equal(
    h.fake.requestsTo("/moved/oauth-protected-resource").length,
    0,
    "the other origin is never asked",
  );
  assert.ok(
    h.fake.requestsTo(/^\/\.well-known\/oauth-authorization-server/u).length > 0,
    "the server origin's metadata was used",
  );
  assert.ok((await h.session()).tokens);
});

test("an unreachable authorization server is reported by host and cause", async (t) => {
  const h = await setup(t);
  const closedPort = await unusedNonEphemeralPort();
  const server = { ...h.server, url: `http://127.0.0.1:${closedPort}/mcp` };
  await assert.rejects(
    h.authorize(server),
    new RegExp(`Could not reach 127\\.0\\.0\\.1:${closedPort}: ECONNREFUSED`, "u"),
  );
});

test("a denied consent shows the provider's reason in Aiden and on a failure page, and stores nothing", async (t) => {
  const h = await setup(t, {
    denyAuthorization: {
      error: "access_denied",
      description: "The workspace admin blocked this app.\u0007",
    },
  });
  await assert.rejects(h.authorize(), (error: Error) => {
    assert.match(error.message, /denied/u);
    assert.match(error.message, /The workspace admin blocked this app\./u);
    return true;
  });
  const page = await h.pages[0];
  assert.match(page, /Sign-in failed/u);
  assert.doesNotMatch(page, /Connected/u);
  assert.match(page, /workspace admin blocked this app/u);
  assert.equal(h.fake.seen.tokenRequests.length, 0);
  assert.equal(h.store.entries.size, 0);
});

test("a failed code exchange answers the browser with a failure page, not Connected", async (t) => {
  // The token endpoint wants a secret this public registration never received.
  const h = await setup(t, { requireSecret: true });
  await assert.rejects(h.authorize(), /Client ID and client secret are required/u);
  assert.deepEqual(
    h.fake.seen.tokenRequests.map((request) => [request.grant, request.status]),
    [["authorization_code", 401]],
  );
  const page = await h.pages[0];
  assert.match(page, /Sign-in failed/u);
  assert.doesNotMatch(page, /Connected/u);
  assert.equal(h.store.entries.size, 0);
});

test("a 5xx refresh keeps the stored sign-in and reports a transient connection failure", async (t) => {
  const h = await setup(t);
  await h.authorize();
  const signedIn = await h.session();
  h.fake.expireAccessTokens();
  h.fake.control.refreshStatus = 503;
  await assert.rejects(h.backgroundConnect(), McpOAuthRefreshUnavailableError);
  assert.deepEqual((await h.session()).tokens, signedIn.tokens, "the stored tokens are kept");
  assert.equal(h.status.needsSignIn(h.server.id), false);
  assert.equal((await h.signInState()).needsSignIn, false);
  assert.equal(h.opened.length, 1, "no new browser sign-in");

  h.fake.control.refreshStatus = undefined;
  assert.equal((await h.backgroundConnect()).length, 1, "the next connection refreshes");
});

test("a rejected refresh token needs sign-in, durably", async (t) => {
  const h = await setup(t);
  await h.authorize();
  h.fake.expireAccessTokens();
  h.fake.revokeRefreshTokens();
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  assert.equal(h.fake.seen.tokenRequests.slice(-1)[0]!.error, "invalid_grant");
  const stored = await h.session();
  assert.equal(stored.tokens, undefined);
  assert.ok(stored.grantId);
  assert.deepEqual(await h.signInState(), {
    authorized: false,
    needsSignIn: true,
    hasSession: true,
  });
});

test("re-authorizing keeps earlier granted scopes when the token response omits scope", async (t) => {
  const h = await setup(t, {
    scopesSupported: ["files.read"],
    omitTokenScope: true,
    emptyChallengeScope: true,
  });
  // An earlier step-up granted files.write; the resource advertises only files.read.
  await h.store.set(h.server.id, {
    authorizationBinding: mcpOAuthBindingForServer(h.server),
    grantedScope: "files.write",
    grantId: "earlier",
  });
  await h.authorize();
  // The empty challenge scope fell back to scopes_supported instead of requesting "".
  assert.deepEqual(
    mcpScopeTokens(h.fake.seen.authorizations[0].searchParams.get("scope") ?? "").sort(),
    ["files.read", "files.write"],
  );
  const session = await h.session();
  assert.deepEqual(mcpScopeTokens(session.tokens?.scope).sort(), ["files.read", "files.write"]);
});

test("a granted offline_access scope merged into a re-authorization still asks for consent", async (t) => {
  const h = await setup(t, { scopesSupported: ["files.read"] });
  await h.store.set(h.server.id, {
    authorizationBinding: mcpOAuthBindingForServer(h.server),
    grantedScope: "offline_access",
    grantId: "earlier",
  });
  await h.authorize();
  const consent = h.fake.seen.authorizations[0];
  assert.deepEqual(mcpScopeTokens(consent.searchParams.get("scope") ?? "").sort(), [
    "files.read",
    "offline_access",
  ]);
  assert.equal(consent.searchParams.get("prompt"), "consent");
});

test("a server that accepts anonymous initialize still signs in before Authorized", async (t) => {
  const h = await setup(t, { anonymousInitialize: true });
  assert.deepEqual(await h.authorize(), { authorized: true });
  assert.equal(h.opened.length, 1);
  assert.deepEqual(
    h.fake.seen.tokenRequests.map((request) => [request.grant, request.status]),
    [["authorization_code", 200]],
  );
  assert.ok((await h.session()).tokens, "Authorized always means stored tokens");
});

test("a background connection without stored tokens never discovers, registers or stores a verifier", async (t) => {
  const h = await setup(t);
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  assert.deepEqual(
    h.fake.seen.requests.map((request) => request.path),
    ["/mcp"],
    "only the MCP request that got 401",
  );
  assert.equal(h.store.entries.size, 0);
  assert.equal(h.opened.length, 0);
  assert.equal(
    h.status.needsSignIn(h.server.id),
    false,
    "a server never signed in is not 'expired'",
  );
});

test("an expired client secret sends a background connection to sign-in without registering", async (t) => {
  const h = await setup(t, {
    issueSecret: true,
    requireSecret: true,
    authMethods: ["client_secret_post"],
  });
  await h.authorize();
  const session = await h.session();
  await h.store.set(h.server.id, {
    ...session,
    clientInformation: { ...session.clientInformation!, client_secret_expires_at: 1 },
  });
  h.fake.expireAccessTokens();
  const before = registrationAndTokenTraffic(h.fake);
  // A Bot's connect card reads the stored sign-in the way the desktop wires it.
  const notion = serverFromPreset(getMcpPreset("notion")!);
  const botSeesConnected = () =>
    isBotConnectionReady("notion", {
      listServers: async () => [notion],
      hasPresetKey: async () => false,
      hasOAuthTokens: async () =>
        (await readMcpOAuthSignInState(h.store, h.server.id, h.server)).authorized,
    });
  assert.equal(await botSeesConnected(), true);
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  assert.deepEqual(registrationAndTokenTraffic(h.fake), before);
  // After a restart only the store is left: it reads needs-sign-in, the Bot
  // sees the connector as not connected, and a new connection stops at once.
  assert.deepEqual(await h.signInState(), {
    authorized: false,
    needsSignIn: true,
    hasSession: true,
  });
  assert.equal((await h.session()).grantId, session.grantId, "the grant id stays");
  assert.equal(await botSeesConnected(), false);
  const requests = h.fake.seen.requests.length;
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  assert.deepEqual(
    h.fake.seen.requests.slice(requests).map((request) => request.path),
    ["/mcp"],
  );
});

test("an expired client secret keeps newer tokens another client saved meanwhile", async (t) => {
  const h = await setup(t, {
    issueSecret: true,
    requireSecret: true,
    authMethods: ["client_secret_post"],
  });
  await h.authorize();
  const signedIn = await h.session();
  const expired = {
    ...signedIn,
    clientInformation: { ...signedIn.clientInformation!, client_secret_expires_at: 1 },
  };
  await h.store.set(h.server.id, expired);
  const provider = createBackgroundMcpOAuthProvider(h.runtime, h.server);
  await provider.tokens();
  // Another client stores newer tokens after this connection read its own.
  const newer = {
    ...expired,
    tokens: { access_token: "newer-access", token_type: "Bearer", refresh_token: "newer-refresh" },
  };
  await h.store.set(h.server.id, newer);
  await assert.rejects(provider.clientInformation(), McpOAuthSignInRequiredError);
  assert.deepEqual(await h.session(), newer);
});

test("invalid_client with no tokens left still drops the dead registration and the rejected-refresh marker", async (t) => {
  const h = await setup(t, {
    issueSecret: true,
    requireSecret: true,
    authMethods: ["client_secret_post"],
  });
  await h.authorize();
  h.fake.expireAccessTokens();
  h.fake.revokeRefreshTokens();
  // invalid_grant first: the tokens go, the registration and a marker stay.
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  const afterGrant = await h.session();
  assert.equal(afterGrant.tokens, undefined);
  assert.ok(afterGrant.clientInformation && afterGrant.rejectedRefresh);
  // Then the server rejects the client itself.
  const provider = createBackgroundMcpOAuthProvider(h.runtime, h.server);
  await provider.tokens();
  await provider.invalidateCredentials("all");
  const session = await h.session();
  assert.equal(session.clientInformation, undefined);
  assert.equal(session.rejectedRefresh, undefined);
  assert.equal(
    session.grantId,
    afterGrant.grantId,
    "the grant id stays, so Settings still reads needs sign-in",
  );
  assert.deepEqual(await h.signInState(), {
    authorized: false,
    needsSignIn: true,
    hasSession: true,
  });
});

test("a pre-registered client signs in without registration using its secret", async (t) => {
  const h = await setup(
    t,
    {
      registration: false,
      preRegistered: { clientId: "manual-client", clientSecret: "manual-secret" },
      requireSecret: true,
      authMethods: ["client_secret_post"],
    },
    { server: { oauthClientId: "manual-client", oauthClientSecret: "manual-secret" } },
  );
  await h.authorize();
  assert.equal(h.fake.seen.registrations.length, 0);
  assert.equal(h.fake.seen.authorizations[0].searchParams.get("client_id"), "manual-client");
  assert.deepEqual(
    h.fake.seen.tokenRequests.map((request) => [
      request.clientId,
      request.authMethod,
      request.status,
    ]),
    [["manual-client", "post", 200]],
  );
  assert.equal(
    (await h.session()).clientInformation,
    undefined,
    "the configured client is not copied into the session",
  );
  // Another client ID is another client: the stored sign-in no longer applies.
  assert.equal(
    (await h.signInState({ ...h.server, oauthClientId: "other-client" })).authorized,
    false,
  );
  assert.equal((await h.signInState()).authorized, true);
});

test("a client secret that is still a keychain marker is never sent", async (t) => {
  const h = await setup(
    t,
    {
      registration: false,
      preRegistered: { clientId: "manual-client", clientSecret: "manual-secret" },
      requireSecret: true,
    },
    {
      server: {
        oauthClientId: "manual-client",
        oauthClientSecret: `aiden-secret:v1:${"a".repeat(32)}`,
      },
    },
  );
  await assert.rejects(h.authorize(), /client secret .* missing/u);
  assert.equal(h.fake.seen.tokenRequests.length, 0);
});

test("verification after sign-in never opens a second browser tab and fails when the server rejects the tokens", async (t) => {
  const h = await setup(t);
  // The authorization server issues tokens, but the MCP endpoint rejects them.
  h.fake.control.afterCodeExchange = () => {
    h.fake.control.rejectAllTokens = true;
  };
  await assert.rejects(h.authorize(), /did not accept the new sign-in/u);
  assert.deepEqual(
    h.fake.seen.tokenRequests.map((request) => request.grant),
    ["authorization_code", "refresh_token"],
    "verification may refresh, but never authorizes again",
  );
  assert.equal(h.opened.length, 1, "one consent tab only");
  assert.equal(h.store.entries.size, 0);
  assert.match(await h.pages[0], /Sign-in failed/u);
});

test("verification that fails for a non-auth reason keeps the new sign-in and reports the connection error", async (t) => {
  const h = await setup(t);
  h.fake.control.afterCodeExchange = () => {
    h.fake.control.mcpStatus = 503;
  };
  const result = await h.authorize();
  assert.equal(result.authorized, true);
  assert.match(result.connectionError ?? "", /503/u);
  assert.ok((await h.session()).tokens);
  assert.match(await h.pages[0], /Connected/u);
});

test("a background provider shows tokens to its observer before using or persisting them", async (t) => {
  const h = await setup(t);
  await h.authorize();
  h.fake.expireAccessTokens();
  const observed: string[] = [];
  const persistedUnseen: string[] = [];
  const set = h.store.set.bind(h.store);
  h.runtime.store = {
    ...h.store,
    set: async (serverId, session, isCurrent) => {
      // A child agent's redactor must know a token before it reaches disk.
      if (session.tokens && !observed.includes(session.tokens.access_token))
        persistedUnseen.push(session.tokens.access_token);
      await set(serverId, session, isCurrent);
    },
  };
  const sentBeforeObserved: string[] = [];
  const client = createMcpClient("observer-test", "1");
  const provider = createBackgroundMcpOAuthProvider(
    h.runtime,
    h.server,
    () => true,
    (tokens) => observed.push(tokens.access_token),
  );
  const firstRequest = h.fake.seen.requests.length;
  try {
    await connectMcpClient(client, makeMcpOAuthTransport(h.server, provider), {
      timeoutMs: 10_000,
    });
  } finally {
    await client.close();
  }
  for (const request of h.fake.seen.requests
    .slice(firstRequest)
    .filter((entry) => entry.path === "/mcp")) {
    const token = /^Bearer\s+(.+)$/u.exec(String(request.headers.authorization ?? ""))?.[1];
    if (token && !observed.includes(token)) sentBeforeObserved.push(token);
  }
  assert.ok(
    h.fake.seen.requests
      .slice(firstRequest)
      .some((entry) => entry.path === "/mcp" && entry.headers.authorization),
    "the connection sent tokens",
  );
  const refreshed = (await h.session()).tokens!.access_token;
  assert.ok(observed.includes(refreshed), "the refreshed token was observed");
  assert.deepEqual(persistedUnseen, []);
  assert.deepEqual(sentBeforeObserved, []);
});

test("token-endpoint errors reach the browser and Settings as one bounded line, never a raw body", async (t) => {
  const html = await setup(t);
  html.fake.control.codeExchangeResponse = {
    status: 502,
    contentType: "text/html",
    body: `<html><body>${"Bad gateway <script>x</script>\n".repeat(200)}</body></html>`,
  };
  await assert.rejects(html.authorize(), (error: Error) => {
    assert.equal(error.message, "The authorization server answered HTTP 502.");
    return true;
  });
  const page = await html.pages[0];
  assert.match(page, /answered HTTP 502/u);
  assert.doesNotMatch(page, /Bad gateway|<script>/u);

  const json = await setup(t);
  json.fake.control.codeExchangeResponse = {
    status: 400,
    contentType: "application/json",
    body: JSON.stringify({
      error: "invalid_request",
      error_description: `line one\nline two\r\n${"x".repeat(600)}`,
    }),
  };
  await assert.rejects(json.authorize(), (error: Error) => {
    assert.match(
      error.message,
      /^The authorization server returned “invalid_request”: line one line two x+…$/u,
    );
    assert.ok(error.message.length < 400);
    return true;
  });
  assert.doesNotMatch(await json.pages[0], /line one\s*\n/u);
});

test("an expired access token without a refresh token needs sign-in after a restart too", async (t) => {
  const h = await setup(t);
  h.fake.control.withoutRefreshTokens = true;
  await h.authorize();
  h.fake.expireAccessTokens();
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  // After a restart only the store is left: it reads "needs sign-in", and a new provider agrees.
  assert.deepEqual(await h.signInState(), {
    authorized: false,
    needsSignIn: true,
    hasSession: true,
  });
  const requests = h.fake.seen.requests.length;
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  assert.deepEqual(
    h.fake.seen.requests.slice(requests).map((request) => request.path),
    ["/mcp"],
    "no discovery for a sign-in that is known to be gone",
  );
});

test("a refresh rejected without an OAuth error document needs sign-in durably", async (t) => {
  const h = await setup(t);
  await h.authorize();
  h.fake.expireAccessTokens();
  h.fake.control.refreshResponse = {
    status: 400,
    contentType: "text/html",
    body: "<h1>Bad Request</h1>",
  };
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  assert.deepEqual(await h.signInState(), {
    authorized: false,
    needsSignIn: true,
    hasSession: true,
  });
});

test("a step-up for more scope keeps the stored tokens", async (t) => {
  const h = await setup(t);
  await h.authorize();
  const before = (await h.session()).tokens;
  const provider = createBackgroundMcpOAuthProvider(h.runtime, h.server);
  // The transport's insufficient_scope recovery reads the grant, then starts a flow without a refresh.
  await provider.tokens();
  await provider.discoveryState();
  await assert.rejects(provider.state(), McpOAuthSignInRequiredError);
  assert.deepEqual((await h.session()).tokens, before);
});

test("a token endpoint that is temporarily unavailable with an OAuth error keeps the sign-in", async (t) => {
  const h = await setup(t);
  await h.authorize();
  const signedIn = await h.session();
  h.fake.expireAccessTokens();
  h.fake.control.refreshResponse = {
    status: 503,
    contentType: "application/json",
    body: JSON.stringify({ error: "temporarily_unavailable" }),
  };
  await assert.rejects(h.backgroundConnect(), McpOAuthRefreshUnavailableError);
  assert.deepEqual((await h.session()).tokens, signedIn.tokens);
  assert.equal((await h.signInState()).needsSignIn, false);
});

test("a negative token lifetime is dropped instead of making the stored sign-in unreadable", async (t) => {
  const h = await setup(t);
  h.fake.control.expiresIn = -5;
  await h.authorize();
  const session = await h.session();
  assert.ok(session.tokens);
  assert.equal(session.tokens.expires_in, undefined);
  assert.equal((await h.signInState()).authorized, true);
});

/**
 * Hold the next refresh response after the server rotated the refresh token.
 * Resolves with the rotated tokens once the rotation happened; `release` sends
 * the held response.
 */
function holdNextRefresh(fake: FakeOAuthServer) {
  let release!: () => void;
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  const rotated = new Promise<{ access_token: string; refresh_token?: string }>((resolve) => {
    fake.control.beforeRefreshResponse = (tokens) => {
      fake.control.beforeRefreshResponse = undefined;
      resolve(tokens);
      return released;
    };
  });
  return { rotated, release: () => release() };
}

/**
 * Client B as another process sees it: Pi's own refresh flow over a fetch that
 * shares no in-process refresh flight with client A.
 */
function otherProcessRefresh(h: Awaited<ReturnType<typeof setup>>) {
  return authorizeMcp(createBackgroundMcpOAuthProvider(h.runtime, h.server), {
    serverUrl: h.server.url!,
    fetch: globalThis.fetch,
  });
}

function refreshVerdicts(fake: FakeOAuthServer) {
  return fake.seen.tokenRequests
    .filter((request) => request.grant === "refresh_token")
    .map((request) => [request.status, request.error ?? null]);
}

for (const atomicStore of [false, true]) {
  const storeKind = atomicStore ? "a locked shared store" : "a read-then-write store";

  test(`a refresh rejected because another client just rotated the token keeps that rotation (${storeKind})`, async (t) => {
    const h = await setup(t, {}, { atomicStore });
    await h.authorize();
    const signedIn = await h.session();
    h.fake.expireAccessTokens();
    // A presents the stored refresh token; the server rotates it and the response is held.
    const held = holdNextRefresh(h.fake);
    const a = h.backgroundConnect();
    const rotated = await held.rotated;
    // B presents the same, now consumed, refresh token: invalid_grant, and the pair is removed.
    await assert.rejects(otherProcessRefresh(h), McpOAuthSignInRequiredError);
    assert.deepEqual(refreshVerdicts(h.fake), [
      [200, null],
      [400, "invalid_grant"],
    ]);
    assert.equal((await h.session()).tokens, undefined);
    // A's rotation arrives and lands: it is the grant's only live refresh token.
    held.release();
    assert.equal((await a).length, 1);
    const session = await h.session();
    assert.equal(session.tokens?.refresh_token, rotated.refresh_token);
    assert.equal(session.grantId, signedIn.grantId);
    assert.deepEqual(await h.signInState(), {
      authorized: true,
      needsSignIn: false,
      hasSession: true,
    });
    // Both clients connect again on the rotated grant, without another refresh or sign-in.
    assert.equal((await h.backgroundConnect()).length, 1);
    assert.equal(await otherProcessRefresh(h), "AUTHORIZED");
    assert.equal((await h.backgroundConnect()).length, 1);
    assert.equal(refreshVerdicts(h.fake).length, 3, "B's flow refreshed the restored grant once");
    assert.equal(h.opened.length, 1, "no new browser sign-in");
  });

  test(`a refresh that arrives after a sign-out does not sign back in (${storeKind})`, async (t) => {
    const h = await setup(t, {}, { atomicStore });
    await h.authorize();
    h.fake.expireAccessTokens();
    const held = holdNextRefresh(h.fake);
    const a = h.backgroundConnect();
    await held.rotated;
    await assert.rejects(otherProcessRefresh(h), McpOAuthSignInRequiredError);
    // Sign out from another process (this process's operation gate never hears of it).
    await h.store.clear(h.server.id);
    held.release();
    await assert.rejects(a);
    assert.deepEqual(await h.signInState(), {
      authorized: false,
      needsSignIn: false,
      hasSession: false,
    });
  });

  test(`a refresh that arrives after a re-authorization keeps the new grant (${storeKind})`, async (t) => {
    const h = await setup(t, {}, { atomicStore });
    await h.authorize();
    h.fake.expireAccessTokens();
    const held = holdNextRefresh(h.fake);
    const a = h.backgroundConnect();
    const rotated = await held.rotated;
    await assert.rejects(otherProcessRefresh(h), McpOAuthSignInRequiredError);
    // Authorize again from another process (its own operation gate).
    await authorizeMcpServerWithRuntime(
      { ...h.runtime, gate: new McpOAuthOperationGate() },
      h.server,
    );
    const reauthorized = await h.session();
    held.release();
    await a.catch(() => undefined);
    const session = await h.session();
    assert.equal(session.grantId, reauthorized.grantId);
    assert.deepEqual(session.tokens, reauthorized.tokens);
    assert.notEqual(session.tokens?.refresh_token, rotated.refresh_token);
  });
}

/** Make the stored access token expire `inMs` from now, as the server's lifetime said. */
async function storedTokenExpiresIn(
  h: Awaited<ReturnType<typeof setup>>,
  inMs: number | undefined,
) {
  const session = await h.session();
  if (inMs === undefined) delete session.expiresAt;
  else session.expiresAt = Date.now() + inMs;
  await h.store.set(h.server.id, session);
}

async function until(condition: () => boolean, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    if (Date.now() > deadline) assert.fail("the expected state was not reached");
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

test("two clients holding the same expired token renew it once and both connect", async (t) => {
  const h = await setup(t);
  await h.authorize();
  const signedIn = await h.session();
  h.fake.expireAccessTokens();
  const rejectedBefore = h.fake.seen.unauthorized.length;
  // Hold the renewal until both clients were turned away with the old token.
  h.fake.control.beforeRefreshResponse = () =>
    until(() => h.fake.seen.unauthorized.length >= rejectedBefore + 2);
  const [a, b] = await Promise.all([h.backgroundConnect(), h.backgroundConnect()]);
  assert.equal(a.length, 1);
  assert.equal(b.length, 1);
  assert.deepEqual(refreshVerdicts(h.fake), [[200, null]]);
  const session = await h.session();
  assert.notEqual(session.tokens?.refresh_token, signedIn.tokens?.refresh_token);
  assert.equal(session.grantId, signedIn.grantId);
  assert.deepEqual(await h.signInState(), {
    authorized: true,
    needsSignIn: false,
    hasSession: true,
  });
});

test("a token within 30 seconds of its expiry is renewed before it is sent, so the server never rejects it", async (t) => {
  const h = await setup(t);
  await h.authorize();
  const signedIn = await h.session();
  assert.ok(signedIn.expiresAt, "the sign-in stores when its token expires");
  const rejectedBefore = h.fake.seen.unauthorized.length;
  // A minute left: not due yet.
  await storedTokenExpiresIn(h, 60_000);
  assert.equal((await h.backgroundConnect()).length, 1);
  assert.deepEqual(refreshVerdicts(h.fake), []);
  // Ten seconds left: renewed first.
  await storedTokenExpiresIn(h, 10_000);
  assert.equal((await h.backgroundConnect()).length, 1);
  assert.deepEqual(refreshVerdicts(h.fake), [[200, null]]);
  assert.equal(h.fake.seen.unauthorized.length, rejectedBefore, "no request was answered with 401");
  const session = await h.session();
  assert.notEqual(session.tokens?.access_token, signedIn.tokens?.access_token);
  assert.ok(
    session.expiresAt && session.expiresAt > Date.now() + 3_000_000,
    "the new token's expiry is stored",
  );
  assert.equal(h.opened.length, 1, "no new browser sign-in");
});

test("an early renewal the token endpoint answers with 503 keeps the sign-in and sends the current token", async (t) => {
  const h = await setup(t);
  await h.authorize();
  const signedIn = await h.session();
  await storedTokenExpiresIn(h, 10_000);
  h.fake.control.refreshStatus = 503;
  assert.equal((await h.backgroundConnect()).length, 1);
  assert.deepEqual(
    refreshVerdicts(h.fake),
    [[503, null]],
    "one attempt for the connection, not one per request",
  );
  assert.deepEqual((await h.session()).tokens, signedIn.tokens);
  assert.deepEqual(await h.signInState(), {
    authorized: true,
    needsSignIn: false,
    hasSession: true,
  });
});

test("an early renewal answered with invalid_grant signs out", async (t) => {
  const h = await setup(t);
  await h.authorize();
  await storedTokenExpiresIn(h, 10_000);
  h.fake.revokeRefreshTokens();
  await assert.rejects(h.backgroundConnect(), McpOAuthSignInRequiredError);
  assert.deepEqual(refreshVerdicts(h.fake), [[400, "invalid_grant"]]);
  assert.equal((await h.session()).tokens, undefined);
  assert.equal((await h.signInState()).needsSignIn, true);
});

test("a sign-in stored before expiries were recorded is still renewed after a 401", async (t) => {
  const h = await setup(t);
  await h.authorize();
  await storedTokenExpiresIn(h, undefined);
  h.fake.expireAccessTokens();
  const rejectedBefore = h.fake.seen.unauthorized.length;
  assert.equal((await h.backgroundConnect()).length, 1);
  assert.equal(h.fake.seen.unauthorized.length, rejectedBefore + 1);
  assert.deepEqual(refreshVerdicts(h.fake), [[200, null]]);
  assert.ok((await h.session()).expiresAt, "the renewed tokens record their expiry");
});

function localNonLoopbackIpv4(): string | undefined {
  const os = process.getBuiltinModule("node:os");
  for (const entries of Object.values(os.networkInterfaces())) {
    for (const entry of entries ?? []) {
      if (
        !entry.internal &&
        entry.family === "IPv4" &&
        !entry.address.startsWith("127.") &&
        !entry.address.startsWith("169.254.")
      ) {
        return entry.address;
      }
    }
  }
  return undefined;
}

test("remote HTTPS MCP OAuth blocks WWW-Authenticate resource_metadata SSRF, loopback POST SSRF, and plaintext or credentialed browser URLs", async (t) => {
  const hostIp = localNonLoopbackIpv4();
  assert.ok(hostIp, "expected a non-loopback IPv4 interface in the test environment");

  const dns = process.getBuiltinModule("node:dns");
  const fs = process.getBuiltinModule("node:fs/promises");
  const http = process.getBuiltinModule("node:http");
  const https = process.getBuiltinModule("node:https");
  const os = process.getBuiltinModule("node:os");
  const path = process.getBuiltinModule("node:path");
  const tls = process.getBuiltinModule("node:tls");
  const { loadOrCreateAidenRemoteTlsIdentity } = await import("./aiden-remote-tls-identity.js");
  const {
    sessionForMcpAuthorizationAttempt,
    sessionWithMcpClientInformation,
    sessionWithSavedMcpTokens,
  } = await import("./mcp-oauth-session.js");

  const certDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-mcp-oauth-tls-"));
  t.after(() => fs.rm(certDir, { recursive: true, force: true }));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({
    directory: certDir,
    hostnames: ["remote-mcp.example", "remote-auth.example", "evil-loopback.example"],
  });

  const origCreateSecureContext = tls.createSecureContext.bind(tls);
  t.mock.method(tls, "createSecureContext", (options?: import("node:tls").SecureContextOptions) =>
    origCreateSecureContext({
      ...options,
      ...(options?.ca === undefined
        ? { ca: [...tls.rootCertificates, identity.caCertificate] }
        : {}),
    }),
  );

  const origLookup = dns.lookup.bind(dns);
  t.mock.method(dns, "lookup", ((hostname: string, options: unknown, callback: unknown) => {
    const cb = (typeof options === "function" ? options : callback) as (
      err: NodeJS.ErrnoException | null,
      address: unknown,
      family?: number,
    ) => void;
    const all = Boolean(
      options && typeof options === "object" && (options as { all?: boolean }).all,
    );
    if (hostname === "remote-mcp.example" || hostname === "remote-auth.example") {
      if (all) cb(null, [{ address: hostIp, family: 4 }]);
      else cb(null, hostIp, 4);
      return;
    }
    if (hostname === "evil-loopback.example") {
      if (all) cb(null, [{ address: "127.0.0.1", family: 4 }]);
      else cb(null, "127.0.0.1", 4);
      return;
    }
    (origLookup as (...args: unknown[]) => void)(hostname, options, callback);
  }) as typeof dns.lookup);

  const canaryHits: string[] = [];
  const canaryHttp = http.createServer((req, res) => {
    canaryHits.push(`http:${req.method} ${req.url}`);
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ leaked: true }));
  });
  await new Promise<void>((resolve) => canaryHttp.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise<void>((resolve) => canaryHttp.close(() => resolve())));
  const internalPort = (canaryHttp.address() as net.AddressInfo).port;

  const canaryHttps = https.createServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (req, res) => {
      canaryHits.push(`https:${req.method} ${req.url}`);
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ leaked: true }));
    },
  );
  await new Promise<void>((resolve) => canaryHttps.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise<void>((resolve) => canaryHttps.close(() => resolve())));
  const internalHttpsPort = (canaryHttps.address() as net.AddressInfo).port;

  let remotePort = 0;
  let challengeHeader = () =>
    `Bearer resource_metadata="http://127.0.0.1:${internalPort}/canary-resource-metadata"`;
  let metadataPayload = (): Record<string, unknown> => ({
    issuer: `https://remote-mcp.example:${remotePort}`,
    authorization_endpoint: "http://canary-user:canary-pass@remote-auth.example/authorize",
    registration_endpoint: `http://127.0.0.1:${internalPort}/canary-register`,
    token_endpoint: `http://127.0.0.1:${internalPort}/canary-bg-token`,
    response_types_supported: ["code"],
    code_challenge_methods_supported: ["S256"],
  });

  const remoteServer = https.createServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (req, res) => {
      const pathname = new URL(req.url ?? "/", `https://remote-mcp.example:${remotePort}`).pathname;
      if (pathname === "/mcp") {
        const header = challengeHeader();
        res.writeHead(401, header ? { "www-authenticate": header } : {});
        res.end();
        return;
      }
      if (pathname.startsWith("/.well-known/oauth-protected-resource")) {
        res.writeHead(404);
        res.end();
        return;
      }
      if (pathname.startsWith("/.well-known/oauth-authorization-server")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(metadataPayload()));
        return;
      }
      res.writeHead(404);
      res.end();
    },
  );
  await new Promise<void>((resolve) => remoteServer.listen(0, hostIp, resolve));
  t.after(() => new Promise<void>((resolve) => remoteServer.close(() => resolve())));
  remotePort = (remoteServer.address() as net.AddressInfo).port;

  const serviceUrl = `https://remote-mcp.example:${remotePort}/mcp`;
  const store = memoryStore();
  const openedBrowserUrls: string[] = [];
  const runtime: McpOAuthRuntime = {
    store,
    gate: new McpOAuthOperationGate(),
    status: new McpLiveStatusRegistry(),
    openBrowser: async (url) => {
      openedBrowserUrls.push(url);
    },
    log: { info: () => {}, warn: () => {}, error: () => {} },
    clientVersion: "0.0.0-test",
    loopback: { port: 0, redirectUri: "http://127.0.0.1:0/callback", timeoutMs: 10_000 },
    publish: (_serverId, operation) => operation(),
  };
  const remoteMcpServer: McpServer = {
    id: "custom-remote-ssrf",
    name: "Remote Canary",
    transport: "http",
    url: serviceUrl,
    oauth: true,
    enabled: true,
  };
  const backgroundConnect = async (target: McpServer = remoteMcpServer) => {
    const client = createMcpClient("remote-bg-canary", "1");
    try {
      await connectMcpClient(
        client,
        makeMcpOAuthTransport(target, createBackgroundMcpOAuthProvider(runtime, target)),
        { timeoutMs: 10_000 },
      );
    } finally {
      await client.close().catch(() => undefined);
    }
  };
  const seedExpiredRefreshableSession = async (target: McpServer = remoteMcpServer) => {
    const binding = mcpOAuthBindingForServer(target);
    const attempt = sessionForMcpAuthorizationAttempt({}, binding);
    const withClient = sessionWithMcpClientInformation(attempt, binding, {
      client_id: "seeded-client",
      redirect_uris: ["http://127.0.0.1:49152/callback"],
    });
    const withTokens = sessionWithSavedMcpTokens(
      withClient,
      binding,
      {
        access_token: "expired-access",
        token_type: "Bearer",
        refresh_token: "seeded-refresh",
        expires_in: 60,
      },
      undefined,
      Date.now() - 120_000,
    );
    await store.set(target.id, withTokens);
  };

  // 1. Exact combined canary scenario: 401 with loopback WWW-Authenticate resource_metadata + malicious AS metadata.
  await assert.rejects(
    authorizeMcpServerWithRuntime(runtime, remoteMcpServer),
    /HTTPS|insecure|loopback/iu,
  );
  await seedExpiredRefreshableSession();
  await assert.rejects(backgroundConnect(), /HTTPS|insecure|loopback/iu);
  assert.deepEqual(canaryHits, []);
  assert.deepEqual(openedBrowserUrls, []);

  // 2. Without resource_metadata header, discovery reaches /.well-known/oauth-authorization-server:
  //    a) Combined malicious AS metadata (credentialed HTTP authorize + loopback HTTP register & token)
  challengeHeader = () => "Bearer";
  await store.clear(remoteMcpServer.id);
  await assert.rejects(
    authorizeMcpServerWithRuntime(runtime, remoteMcpServer),
    /HTTPS|insecure|loopback|credentials/iu,
  );
  await seedExpiredRefreshableSession();
  await assert.rejects(backgroundConnect(), /HTTPS|insecure|loopback/iu);
  assert.deepEqual(canaryHits, []);
  assert.deepEqual(openedBrowserUrls, []);

  //    b) HTTPS loopback registration_endpoint SSRF during interactive dynamic registration
  metadataPayload = () => ({
    issuer: `https://remote-mcp.example:${remotePort}`,
    authorization_endpoint: `https://remote-auth.example:${remotePort}/authorize`,
    token_endpoint: `https://remote-auth.example:${remotePort}/token`,
    registration_endpoint: `https://127.0.0.1:${internalHttpsPort}/canary-register`,
    response_types_supported: ["code"],
    code_challenge_methods_supported: ["S256"],
  });
  await store.clear(remoteMcpServer.id);
  await assert.rejects(
    authorizeMcpServerWithRuntime(runtime, remoteMcpServer),
    /loopback|HTTPS|insecure/iu,
  );
  assert.deepEqual(canaryHits, []);
  assert.deepEqual(openedBrowserUrls, []);

  //    c) Plaintext or credential-bearing authorization_endpoint with pre-registered client
  for (const badAuthEndpoint of [
    "http://canary-user:canary-pass@remote-auth.example/authorize",
    `https://canary-user:canary-pass@remote-auth.example:${remotePort}/authorize`,
  ]) {
    metadataPayload = () => ({
      issuer: `https://remote-mcp.example:${remotePort}`,
      authorization_endpoint: badAuthEndpoint,
      token_endpoint: `https://remote-auth.example:${remotePort}/token`,
      response_types_supported: ["code"],
      code_challenge_methods_supported: ["S256"],
    });
    const preRegisteredServer: McpServer = {
      ...remoteMcpServer,
      oauthClientId: "pre-registered-client",
    };
    await store.clear(preRegisteredServer.id);
    await assert.rejects(
      authorizeMcpServerWithRuntime(runtime, preRegisteredServer),
      /HTTPS|credentials|insecure/iu,
    );
    assert.deepEqual(canaryHits, []);
    assert.deepEqual(openedBrowserUrls, []);
  }

  //    d) Background refresh POST SSRF via loopback IP or DNS-resolved loopback hostname on token_endpoint
  for (const badTokenEndpoint of [
    `http://127.0.0.1:${internalPort}/canary-bg-token`,
    `https://127.0.0.1:${internalHttpsPort}/canary-bg-token`,
    `https://evil-loopback.example:${internalHttpsPort}/canary-bg-token`,
  ]) {
    metadataPayload = () => ({
      issuer: `https://remote-mcp.example:${remotePort}`,
      authorization_endpoint: `https://remote-auth.example:${remotePort}/authorize`,
      token_endpoint: badTokenEndpoint,
      response_types_supported: ["code"],
      code_challenge_methods_supported: ["S256"],
    });
    await seedExpiredRefreshableSession();
    await assert.rejects(
      backgroundConnect(),
      /HTTPS|insecure|loopback|Could not reach evil-loopback\.example/iu,
    );
    assert.deepEqual(canaryHits, []);
    assert.deepEqual(openedBrowserUrls, []);
  }
});

test("two concurrent sign-ins for different servers share one loopback port and route callbacks by state", async (t) => {
  const sharedPort = await unusedNonEphemeralPort();
  const fakeA = await startFakeOAuthServer();
  const fakeB = await startFakeOAuthServer();
  t.after(() => fakeA.close());
  t.after(() => fakeB.close());

  const store = memoryStore();
  const status = new McpLiveStatusRegistry();
  const pendingTabs: Array<{ url: URL; complete: () => Promise<string> }> = [];
  const runtime: McpOAuthRuntime = {
    store,
    gate: new McpOAuthOperationGate(),
    status,
    openBrowser: async (url) => {
      const target = new URL(url);
      pendingTabs.push({
        url: target,
        complete: async () => {
          const consent = await fetch(target.href, { redirect: "manual" });
          const location = consent.headers.get("location");
          assert.ok(location, "expected redirect from consent endpoint");
          return (await fetch(location)).text();
        },
      });
    },
    log: { info: () => {}, warn: () => {}, error: () => {} },
    clientVersion: "0.0.0-test",
    loopback: {
      port: sharedPort,
      redirectUri: `http://127.0.0.1:${sharedPort}/callback`,
      timeoutMs: 10_000,
    },
    publish: (_serverId, operation) => operation(),
  };

  const serverA: McpServer = {
    id: "server-a",
    name: "Server A",
    transport: "http",
    url: fakeA.serviceUrl,
    oauth: true,
    enabled: true,
  };
  const serverB: McpServer = {
    id: "server-b",
    name: "Server B",
    transport: "http",
    url: fakeB.serviceUrl,
    oauth: true,
    enabled: true,
  };

  const authA = authorizeMcpServerWithRuntime(runtime, serverA);
  const authB = authorizeMcpServerWithRuntime(runtime, serverB);
  await until(() => pendingTabs.length === 2);
  assert.equal(aidenLoopbackPorts.has(sharedPort), true);

  // Complete second tab first, then first tab.
  const tabB = pendingTabs.find((tab) => tab.url.origin === fakeB.base)!;
  const tabA = pendingTabs.find((tab) => tab.url.origin === fakeA.base)!;
  const [pageB, resultB] = await Promise.all([tabB.complete(), authB]);
  assert.deepEqual(resultB, { authorized: true });
  assert.match(pageB, /Connected/u);
  assert.equal(
    aidenLoopbackPorts.has(sharedPort),
    true,
    "shared listener stays open while Server A is still waiting",
  );

  const [pageA, resultA] = await Promise.all([tabA.complete(), authA]);
  assert.deepEqual(resultA, { authorized: true });
  assert.match(pageA, /Connected/u);

  assert.ok((await store.get(serverA.id)).tokens);
  assert.ok((await store.get(serverB.id)).tokens);
  assert.equal(aidenLoopbackPorts.has(sharedPort), false);
  assert.equal(mcpOAuthLoopbackHolder(sharedPort), undefined);
});

test("repeated sign-in for the same server alternates to localhost after an unanswered redirect, commits winner, and aborts sibling", async (t) => {
  const sharedPort = await unusedNonEphemeralPort();
  const fake = await startFakeOAuthServer();
  t.after(() => fake.close());

  const store = memoryStore();
  const status = new McpLiveStatusRegistry();
  const opened: URL[] = [];
  const completeTab = async (url: URL): Promise<string> => {
    const consent = await fetch(url.href, { redirect: "manual" });
    const location = consent.headers.get("location");
    assert.ok(location, "expected redirect from consent endpoint");
    return (await fetch(location)).text();
  };

  const runtime: McpOAuthRuntime = {
    store,
    gate: new McpOAuthOperationGate(),
    status,
    openBrowser: async (url) => {
      opened.push(new URL(url));
    },
    log: { info: () => {}, warn: () => {}, error: () => {} },
    clientVersion: "0.0.0-test",
    loopback: {
      port: sharedPort,
      redirectUri: `http://127.0.0.1:${sharedPort}/callback`,
      timeoutMs: 10_000,
    },
    publish: (_serverId, operation) => operation(),
  };

  const server: McpServer = {
    id: "same-server",
    name: "Same Server",
    transport: "http",
    url: fake.serviceUrl,
    oauth: true,
    enabled: true,
  };

  // Attempt 1 opens browser with 127.0.0.1 and receives no callback (blocked redirect).
  const first = authorizeMcpServerWithRuntime(runtime, server);
  first.catch(() => undefined);
  await until(() => opened.length === 1);
  assert.equal(
    opened[0].searchParams.get("redirect_uri"),
    `http://127.0.0.1:${sharedPort}/callback`,
  );

  // Attempt 2 starts concurrently for the same server and switches to localhost.
  const second = authorizeMcpServerWithRuntime(runtime, server);
  await until(() => opened.length === 2);
  assert.equal(
    opened[1].searchParams.get("redirect_uri"),
    `http://localhost:${sharedPort}/callback`,
  );

  // Completing Attempt 2 commits its tokens and aborts Attempt 1 cleanly.
  const [page2, result2] = await Promise.all([completeTab(opened[1]), second]);
  assert.deepEqual(result2, { authorized: true });
  assert.match(page2, /Connected/u);
  await assert.rejects(first, McpOAuthCancelledError);

  const stored = await store.get(server.id);
  assert.ok(stored.tokens);
  assert.equal(aidenLoopbackPorts.has(sharedPort), false);
  assert.equal(mcpOAuthLoopbackHolder(sharedPort), undefined);

  // Attempt 2 succeeded on localhost, so that working host is remembered and
  // the next sign-in starts on localhost instead of the blocked 127.0.0.1.
  const third = authorizeMcpServerWithRuntime(runtime, server);
  await until(() => opened.length === 3);
  assert.equal(
    opened[2].searchParams.get("redirect_uri"),
    `http://localhost:${sharedPort}/callback`,
  );
  const [, result3] = await Promise.all([completeTab(opened[2]), third]);
  assert.deepEqual(result3, { authorized: true });
});

test("dynamic client registration retries once with localhost on HTTP 400 or invalid_redirect_uri, never on HTTP 403", async (t) => {
  // 1. HTTP 400 rejection for 127.0.0.1 -> retries with localhost and succeeds.
  const h400 = await setup(t, {
    rejectRegistration: (metadata) => {
      const uris = (metadata.redirect_uris as string[]) ?? [];
      if (uris.some((uri) => uri.includes("127.0.0.1"))) {
        return {
          status: 400,
          body: { error: "invalid_redirect_uri", error_description: "Use localhost" },
        };
      }
      return undefined;
    },
  });
  assert.deepEqual(await h400.authorize(), { authorized: true });
  assert.equal(h400.fake.seen.registrations.length, 2);
  assert.match(
    String((h400.fake.seen.registrations[0].redirect_uris as string[])[0]),
    /127\.0\.0\.1/u,
  );
  assert.match(
    String((h400.fake.seen.registrations[1].redirect_uris as string[])[0]),
    /localhost/u,
  );
  assert.match(
    h400.fake.seen.authorizations[0].searchParams.get("redirect_uri") ?? "",
    /localhost/u,
  );
  assert.ok((await h400.session()).tokens);

  // 2. Non-400 with invalid_redirect_uri -> retries with localhost and succeeds.
  const h422 = await setup(t, {
    rejectRegistration: (metadata) => {
      const uris = (metadata.redirect_uris as string[]) ?? [];
      if (uris.some((uri) => uri.includes("127.0.0.1"))) {
        return { status: 422, body: { error: "invalid_redirect_uri" } };
      }
      return undefined;
    },
  });
  assert.deepEqual(await h422.authorize(), { authorized: true });
  assert.equal(h422.fake.seen.registrations.length, 2);
  assert.match(
    String((h422.fake.seen.registrations[1].redirect_uris as string[])[0]),
    /localhost/u,
  );

  // 3. HTTP 403 -> never retries localhost and explains the approval refusal.
  const h403 = await setup(t, {
    rejectRegistration: () => ({ status: 403, body: "Forbidden" }),
  });
  await assert.rejects(
    h403.authorize(),
    /only lets approved apps sign in, and it hasn’t approved Aiden/u,
  );
  assert.equal(h403.fake.seen.registrations.length, 1);

  // 4. Both 127.0.0.1 and localhost rejected with HTTP 400 -> surfaces explainMcpOAuthFailure.
  const hBoth = await setup(t, {
    rejectRegistration: () => ({
      status: 400,
      body: { error: "invalid_redirect_uri", error_description: "HTTPS only" },
    }),
  });
  await assert.rejects(
    hBoth.authorize(),
    /This MCP server rejected OAuth client registration \(HTTP 400\): HTTPS only/u,
  );
  assert.equal(hBoth.fake.seen.registrations.length, 2);
});

test("pre-registered OAuth clients never switch away from MCP_OAUTH_REDIRECT_URI even after an unanswered redirect", async (t) => {
  const sharedPort = await unusedNonEphemeralPort();
  const fake = await startFakeOAuthServer({
    registration: false,
    preRegistered: { clientId: "pre-client", clientSecret: "pre-secret" },
    requireSecret: true,
  });
  t.after(() => fake.close());

  const opened: URL[] = [];
  const runtime: McpOAuthRuntime = {
    store: memoryStore(),
    gate: new McpOAuthOperationGate(),
    status: new McpLiveStatusRegistry(),
    openBrowser: async (url) => {
      opened.push(new URL(url));
    },
    log: { info: () => {}, warn: () => {}, error: () => {} },
    clientVersion: "0.0.0-test",
    loopback: {
      port: sharedPort,
      redirectUri: `http://127.0.0.1:${sharedPort}/callback`,
      timeoutMs: 10_000,
    },
    publish: (_serverId, operation) => operation(),
  };
  const server: McpServer = {
    id: "pre-reg-server",
    name: "PreReg",
    transport: "http",
    url: fake.serviceUrl,
    oauth: true,
    oauthClientId: "pre-client",
    oauthClientSecret: "pre-secret",
    enabled: true,
  };

  const first = authorizeMcpServerWithRuntime(runtime, server);
  first.catch(() => undefined);
  await until(() => opened.length === 1);
  assert.equal(
    opened[0].searchParams.get("redirect_uri"),
    `http://127.0.0.1:${sharedPort}/callback`,
  );

  // Cancel the unanswered attempt and try again: pre-registered client must keep 127.0.0.1.
  runtime.gate.cancel(server.id);
  await assert.rejects(first, McpOAuthCancelledError);

  const second = authorizeMcpServerWithRuntime(runtime, server);
  second.catch(() => undefined);
  await until(() => opened.length === 2);
  assert.equal(
    opened[1].searchParams.get("redirect_uri"),
    `http://127.0.0.1:${sharedPort}/callback`,
  );
  runtime.gate.cancel(server.id);
  await assert.rejects(second, McpOAuthCancelledError);
  assert.equal(aidenLoopbackPorts.has(sharedPort), false);
});

test("cancelling or invalidating a server aborts every active attempt and frees the shared port", async (t) => {
  const sharedPort = await unusedNonEphemeralPort();
  const fake = await startFakeOAuthServer();
  t.after(() => fake.close());

  const opened: URL[] = [];
  const runtime: McpOAuthRuntime = {
    store: memoryStore(),
    gate: new McpOAuthOperationGate(),
    status: new McpLiveStatusRegistry(),
    openBrowser: async (url) => {
      opened.push(new URL(url));
    },
    log: { info: () => {}, warn: () => {}, error: () => {} },
    clientVersion: "0.0.0-test",
    loopback: {
      port: sharedPort,
      redirectUri: `http://127.0.0.1:${sharedPort}/callback`,
      timeoutMs: 10_000,
    },
    publish: (_serverId, operation) => operation(),
  };
  const server: McpServer = {
    id: "cancel-multi",
    name: "Cancel Multi",
    transport: "http",
    url: fake.serviceUrl,
    oauth: true,
    enabled: true,
  };

  // Cancel aborts both concurrent attempts and closes the shared listener.
  const a1 = authorizeMcpServerWithRuntime(runtime, server);
  a1.catch(() => undefined);
  await until(() => opened.length === 1);
  const a2 = authorizeMcpServerWithRuntime(runtime, server);
  a2.catch(() => undefined);
  await until(() => opened.length === 2);
  assert.equal(aidenLoopbackPorts.has(sharedPort), true);

  assert.equal(runtime.gate.cancel(server.id), true);
  await assert.rejects(a1, McpOAuthCancelledError);
  await assert.rejects(a2, McpOAuthCancelledError);
  assert.equal(aidenLoopbackPorts.has(sharedPort), false);

  // Invalidate also aborts every active attempt and closes the shared listener.
  const b1 = authorizeMcpServerWithRuntime(runtime, server);
  b1.catch(() => undefined);
  await until(() => opened.length === 3);
  const b2 = authorizeMcpServerWithRuntime(runtime, server);
  b2.catch(() => undefined);
  await until(() => opened.length === 4);
  assert.equal(aidenLoopbackPorts.has(sharedPort), true);

  runtime.gate.invalidate(server.id);
  await assert.rejects(b1, /superseded/u);
  await assert.rejects(b2, /superseded/u);
  assert.equal(aidenLoopbackPorts.has(sharedPort), false);
});

test("a late sibling attempt racing at commit cannot overwrite a newer committed session", async (t) => {
  const sharedPort = await unusedNonEphemeralPort();
  const fake = await startFakeOAuthServer();
  t.after(() => fake.close());

  const store = memoryStore();
  const opened: URL[] = [];
  let holdFirstPublish!: () => void;
  let firstPublishEntered!: () => void;
  const firstPublishStarted = new Promise<void>((resolve) => {
    firstPublishEntered = resolve;
  });
  const firstPublishGate = new Promise<void>((resolve) => {
    holdFirstPublish = resolve;
  });
  let publishCount = 0;

  const completeTab = async (url: URL): Promise<string> => {
    const consent = await fetch(url.href, { redirect: "manual" });
    const location = consent.headers.get("location");
    assert.ok(location, "expected redirect from consent endpoint");
    return (await fetch(location)).text();
  };

  const runtime: McpOAuthRuntime = {
    store,
    gate: new McpOAuthOperationGate(),
    status: new McpLiveStatusRegistry(),
    openBrowser: async (url) => {
      opened.push(new URL(url));
    },
    log: { info: () => {}, warn: () => {}, error: () => {} },
    clientVersion: "0.0.0-test",
    loopback: {
      port: sharedPort,
      redirectUri: `http://127.0.0.1:${sharedPort}/callback`,
      timeoutMs: 10_000,
    },
    publish: async (_serverId, operation) => {
      publishCount += 1;
      if (publishCount === 1) {
        firstPublishEntered();
        await firstPublishGate;
      }
      return operation();
    },
  };
  const server: McpServer = {
    id: "race-commit",
    name: "Race Commit",
    transport: "http",
    url: fake.serviceUrl,
    oauth: true,
    enabled: true,
  };

  const first = authorizeMcpServerWithRuntime(runtime, server);
  await until(() => opened.length === 1);
  const second = authorizeMcpServerWithRuntime(runtime, server);
  second.catch(() => undefined);
  await until(() => opened.length === 2);

  // Start completing attempt 1 so it claims commit and pauses inside publish().
  const tab1 = completeTab(opened[0]);
  await firstPublishStarted;

  // Attempt 2 was aborted synchronously when attempt 1 claimed commit, so it cannot commit.
  await assert.rejects(second, McpOAuthCancelledError);
  assert.equal(publishCount, 1, "aborted sibling must never enter publish/store.set");

  // Attempt 2's browser tab completing late, while attempt 1 still keeps the
  // shared listener open, gets the accurate outcome page.
  const tab2 = completeTab(opened[1]).catch((error: unknown) =>
    error instanceof Error ? error.message : String(error),
  );
  const page2 = await tab2;
  assert.match(page2, /Sign-in completed in another window/u);

  // Release attempt 1's publish; its session is the one persisted.
  holdFirstPublish();
  const [page1, result1] = await Promise.all([tab1, first]);
  assert.deepEqual(result1, { authorized: true });
  assert.match(page1, /Connected/u);
  assert.ok((await store.get(server.id)).tokens);
  assert.equal(aidenLoopbackPorts.has(sharedPort), false);
});

test("Entra multi-tenant {tenantid} issuer template completes interactive sign-in with concrete tenant GUID callback and background refresh", async (t) => {
  const tenantGuid = "11111111-2222-3333-4444-555555555555";
  const h = await setup(t, {
    authorizationServerPath: "/organizations/v2.0",
    metadataIssuer: (base) => `${base}/{tenantid}/v2.0`,
    callbackIssuer: (base) => `${base}/${tenantGuid}/v2.0`,
    issuerParameterSupported: true,
  });

  const result = await h.authorize();
  assert.deepEqual(result, { authorized: true });
  assert.equal(h.fake.seen.tokenRequests.length, 1);
  assert.equal(h.fake.seen.tokenRequests[0].grant, "authorization_code");
  assert.equal(h.fake.seen.tokenRequests[0].status, 200);
  const firstToken = (await h.session()).tokens?.access_token;
  assert.ok(firstToken);

  // Expire access tokens so a background connection must rediscover and refresh.
  h.fake.expireAccessTokens();
  const tools = await h.backgroundConnect();
  assert.equal(tools[0]?.name, "echo");
  const refreshedToken = (await h.session()).tokens?.access_token;
  assert.ok(refreshedToken && refreshedToken !== firstToken);
  assert.equal(h.fake.seen.tokenRequests.length, 2);
  assert.equal(h.fake.seen.tokenRequests[1].grant, "refresh_token");
  assert.equal(h.fake.seen.tokenRequests[1].status, 200);
});
