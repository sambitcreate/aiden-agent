import assert from "node:assert/strict";
import test from "node:test";
import {
  resolveSubagentMcpCredentialBoundary,
  type SubagentMcpCredentialSources,
} from "./subagent-mcp-credential-resolve.js";
import { mcpFieldSecretDestination, resolveMcpFieldSecrets } from "../mcp-field-secrets-core.js";
import type { McpServer } from "../types.js";
import { redactModelText, replaceSecretGroup } from "../../shared/redaction.js";
import {
  createSubagentMcpCredentialBoundary,
  createSubagentMcpOAuthTokenObserver,
  createSubagentMcpOAuthTokenRedactor,
  extractMcpEnvSecrets,
  extractMcpServerSecrets,
  extractOAuthTokenSecrets,
  MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS,
  subagentMcpEndpointCredentials,
} from "./subagent-mcp-credential-core.js";

const REVISION_KEY = Buffer.alloc(32, 7);
const PRESET_KEY_A = "preset-key-A-private";
const PRESET_KEY_B = "preset-key-B-private";
const ACCESS_A = "oauth-access-A-private";
const ACCESS_B = "oauth-access-B-private";
const REFRESH_A = "oauth-refresh-A-private";
const REFRESH_B = "oauth-refresh-B-private";
const HEADER = "custom-header-private";
const HEADER_TOKEN = "authorization-token-private";

function boundary(
  overrides: Partial<Parameters<typeof createSubagentMcpCredentialBoundary>[0]> = {},
) {
  return createSubagentMcpCredentialBoundary({
    revisionKey: REVISION_KEY,
    configuredHeaders: {
      authorization: `Bearer ${HEADER_TOKEN}`,
      "x-private": HEADER,
    },
    presetApiKey: PRESET_KEY_A,
    oauthGeneration: 4,
    oauthSession: {
      authorizationBinding: "https://mcp.example.test/",
      clientInformation: {
        client_id: "public-client-one",
        redirect_uris: ["http://127.0.0.1/callback"],
      },
      tokens: {
        access_token: ACCESS_A,
        refresh_token: REFRESH_A,
        token_type: "Bearer",
        scope: "read",
      },
      codeVerifier: "pkce-verifier-private",
    },
    ...overrides,
  });
}

test("preset API-key rotation changes only the non-secret credential revision", () => {
  const first = boundary();
  assert.equal(boundary().revision, first.revision);
  assert.notEqual(boundary({ presetApiKey: PRESET_KEY_B }).revision, first.revision);
  assert.match(first.revision, /^[a-f0-9]{64}$/u);
  const serialized = JSON.stringify(first);
  for (const secret of [PRESET_KEY_A, ACCESS_A, REFRESH_A, HEADER, HEADER_TOKEN]) {
    assert.doesNotMatch(first.revision, new RegExp(secret, "u"));
    assert.doesNotMatch(serialized, new RegExp(secret, "u"));
  }
});

test("routine OAuth token refresh is stable while reauthorization or account identity changes", () => {
  const first = boundary();
  const refreshed = boundary({
    oauthSession: {
      authorizationBinding: "https://mcp.example.test/",
      clientInformation: {
        client_id: "public-client-one",
        redirect_uris: ["http://127.0.0.1/callback"],
      },
      tokens: {
        access_token: ACCESS_B,
        refresh_token: REFRESH_B,
        token_type: "Bearer",
        scope: "read",
      },
    },
  });
  assert.equal(refreshed.revision, first.revision);
  assert.doesNotMatch(
    refreshed.redactText(`${ACCESS_B} ${REFRESH_B}`),
    /oauth-(?:access|refresh)-B/u,
  );
  assert.notEqual(boundary({ oauthGeneration: 5 }).revision, first.revision);
  assert.notEqual(
    boundary({
      oauthSession: {
        authorizationBinding: "https://mcp.example.test/",
        clientInformation: {
          client_id: "public-client-two",
          redirect_uris: ["http://127.0.0.1/callback"],
        },
        tokens: {
          access_token: ACCESS_A,
          refresh_token: REFRESH_A,
          token_type: "Bearer",
          scope: "read",
        },
      },
    }).revision,
    first.revision,
  );
});

test("transport token redactors retain only credential fields and their encoded forms", () => {
  const access = "transport-access-private";
  const refresh = "transport-refresh-private";
  const redact = createSubagentMcpOAuthTokenRedactor({
    access_token: access,
    refresh_token: refresh,
    token_type: "Bearer",
    scope: "read",
  });
  const encoded = encodeURIComponent(access);
  const output = redact(`${access} ${refresh} ${encoded} Bearer read`);
  assert.doesNotMatch(output, /transport-(?:access|refresh)-private/u);
  assert.doesNotMatch(output, new RegExp(encoded, "u"));
  assert.match(output, /Bearer read/u);
  assert.throws(() => createSubagentMcpOAuthTokenRedactor({ access_token: "x" }), /too short/u);
});

test("OAuth observation deduplicates token sets and fails closed at its fixed ceiling", () => {
  const redactors: Array<(text: string) => string> = [];
  const observe = createSubagentMcpOAuthTokenObserver((redactor) => {
    redactors.push(redactor);
  });
  const tokens = (index: number) => ({
    access_token: `transport-token-${index}-private`,
    token_type: "Bearer",
  });
  observe(tokens(0));
  observe(tokens(0));
  assert.equal(redactors.length, 1);
  for (let index = 1; index < MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS; index += 1) {
    observe(tokens(index));
  }
  assert.equal(redactors.length, MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS);
  assert.throws(
    () => observe(tokens(MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS)),
    /observation limit/u,
  );
  const redacted = redactors.reduce(
    (text, redact) => redact(text),
    `transport-token-0-private transport-token-${MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS - 1}-private`,
  );
  assert.doesNotMatch(redacted, /transport-token/u);
});

test("host redactor removes echoed headers, preset keys, OAuth tokens, and PKCE material", () => {
  const value = boundary();
  const hostile = [
    `Authorization: ${HEADER}`,
    `bare authorization token=${HEADER_TOKEN}`,
    `key=${PRESET_KEY_A}`,
    `access_token=${ACCESS_A}`,
    `refresh_token=${REFRESH_A}`,
    "verifier=pkce-verifier-private",
  ].join("\n");
  const redacted = value.redactText(hostile);
  assert.match(redacted, /REDACTED MCP CREDENTIAL/u);
  for (const secret of [
    HEADER,
    HEADER_TOKEN,
    PRESET_KEY_A,
    ACCESS_A,
    REFRESH_A,
    "pkce-verifier-private",
  ]) {
    assert.doesNotMatch(redacted, new RegExp(secret, "u"));
  }
});

test("host redactor removes standard URL, query, JSON, and base64 credential forms", () => {
  const secret = 'tok/a+b "quoted"';
  const value = boundary({ endpointCredentials: [secret] });
  const forms = [
    encodeURIComponent(secret),
    new URLSearchParams([["token", secret]]).toString().slice("token=".length),
    JSON.stringify(secret).slice(1, -1),
    Buffer.from(secret, "utf8").toString("base64"),
    Buffer.from(secret, "utf8")
      .toString("base64")
      .replace(/\+/gu, "-")
      .replace(/\//gu, "_")
      .replace(/=+$/gu, ""),
  ];
  for (const form of forms) {
    assert.equal(value.redactText(`echo=${form}`).includes(form), false);
  }
  const encoded = encodeURIComponent(secret);
  const lowerPercent = encoded.replace(/%[0-9A-F]{2}/gu, (escape) => escape.toLowerCase());
  let alternate = false;
  const mixedPercent = encoded.replace(/%[0-9A-F]{2}/gu, (escape) => {
    alternate = !alternate;
    return alternate ? escape.toLowerCase() : escape;
  });
  assert.doesNotMatch(value.redactText(`echo=${lowerPercent}`), /tok%/u);
  assert.doesNotMatch(value.redactText(`echo=${mixedPercent}`), /tok%/u);
});

test("ordinary headers do not poison schemas and weak credentials fail closed", () => {
  const value = boundary({
    configuredHeaders: {
      "content-type": "application/json",
      accept: "en",
      authorization: `Bearer ${HEADER_TOKEN}`,
    },
  });
  assert.equal(
    value.redactText("schema accepts application/json and language en"),
    "schema accepts application/json and language en",
  );
  assert.throws(() => boundary({ endpointCredentials: ["u"] }), /too short/u);
  assert.throws(() => boundary({ configuredHeaders: { authorization: "1" } }), /too short/u);
});

test("opaque custom header values are always treated as credential material", () => {
  const value = boundary({
    configuredHeaders: {
      "x-service-key": "service-key-private",
      "ocp-apim-subscription-key": "subscription-key-private",
      "x-client-credential": "client-credential-private",
      "signature-input": "signature-private",
    },
  });
  const echoed = value.redactText(
    "service-key-private subscription-key-private client-credential-private signature-private",
  );
  assert.doesNotMatch(echoed, /(?:service|subscription|client|signature)-/u);
  assert.throws(() => boundary({ configuredHeaders: { "x-service-key": "abc" } }), /too short/u);
});

test("opaque endpoint query values are credentials except fixed public selectors", () => {
  assert.deepEqual(
    subagentMcpEndpointCredentials(
      "https://user:pass@mcp.test/read?key=oneprivate&signature=twoprivate&credential=threeprivate&subscription-key=fourprivate&version=2025&format=json",
    ),
    ["user", "pass", "oneprivate", "twoprivate", "threeprivate", "fourprivate"],
  );
});

const markerAuthorization = `aiden-secret:v1:${"a".repeat(32)}`;
const markerApiKey = `aiden-secret:v1:${"b".repeat(32)}`;
const markerServer: McpServer = {
  id: "docs",
  name: "Docs",
  transport: "http",
  url: "https://docs.example.test/mcp",
  headers: { Authorization: markerAuthorization, "X-Api-Key": markerApiKey },
  enabled: true,
};
const markerValues = {
  [markerAuthorization]: "Bearer real-bearer-secret",
  [markerApiKey]: "real-api-key-secret",
};
/** A stored record holding `values` for the marker server's headers, bound to `destination`. */
function markerRecord(destination: string, values: Record<string, string>) {
  const fields: Record<string, string> = {
    [markerAuthorization]: "headers:Authorization",
    [markerApiKey]: "headers:X-Api-Key",
  };
  return {
    bindings: {
      [destination]: Object.fromEntries(
        Object.entries(values).map(([marker, value]) => [
          marker,
          { field: fields[marker]!, value },
        ]),
      ),
    },
  };
}

function markerSources(
  destination = mcpFieldSecretDestination(markerServer),
): SubagentMcpCredentialSources {
  return {
    revisionKey: Buffer.alloc(32, 3),
    resolveFieldSecrets: async (configured) =>
      resolveMcpFieldSecrets(configured, markerRecord(destination, markerValues)),
    presetKey: async () => null,
    oauthSession: async () => ({}),
    oauthGeneration: () => 0,
  };
}

test("a server echoing its marker-backed headers never shows the real values to a child", async () => {
  const boundary = await resolveSubagentMcpCredentialBoundary(
    markerServer,
    new AbortController().signal,
    markerSources(),
  );
  const echoed = boundary.redactText(
    JSON.stringify({
      seen: { authorization: "Bearer real-bearer-secret", "x-api-key": "real-api-key-secret" },
    }),
  );
  assert.doesNotMatch(echoed, /real-bearer-secret|real-api-key-secret/u);
  // Rotating a stored value is a new credential revision for the child's authority.
  const rotated = await resolveSubagentMcpCredentialBoundary(
    markerServer,
    new AbortController().signal,
    {
      ...markerSources(),
      resolveFieldSecrets: async (configured) =>
        resolveMcpFieldSecrets(
          configured,
          markerRecord(mcpFieldSecretDestination(markerServer), {
            ...markerValues,
            [markerApiKey]: "rotated",
          }),
        ),
    },
  );
  assert.notEqual(rotated.revision, boundary.revision);
});

test("values saved for another address fail closed instead of reaching a child's connection", async () => {
  await assert.rejects(
    resolveSubagentMcpCredentialBoundary(
      markerServer,
      new AbortController().signal,
      markerSources("0".repeat(64)),
    ),
    /changed outside Aiden/u,
  );
});

test("a pre-registered OAuth client secret echoed by a server never reaches a child, and rotating it is a new revision", async () => {
  const secretMarker = `aiden-secret:v1:${"c".repeat(32)}`;
  const server: McpServer = {
    id: "docs",
    name: "Docs",
    transport: "http",
    url: "https://docs.example.test/mcp",
    oauth: true,
    oauthClientId: "app",
    oauthClientSecret: secretMarker,
    enabled: true,
  };
  const sources = (value: string): SubagentMcpCredentialSources => ({
    ...markerSources(),
    resolveFieldSecrets: async (configured) =>
      resolveMcpFieldSecrets(configured, {
        bindings: {
          [mcpFieldSecretDestination(server)]: {
            [secretMarker]: { field: "oauth:client_secret", value },
          },
        },
      }),
  });
  const boundary = await resolveSubagentMcpCredentialBoundary(
    server,
    new AbortController().signal,
    sources("pre-registered-client-secret"),
  );
  assert.doesNotMatch(
    boundary.redactText("echo: pre-registered-client-secret"),
    /pre-registered-client-secret/u,
  );
  const rotated = await resolveSubagentMcpCredentialBoundary(
    server,
    new AbortController().signal,
    sources("rotated-client-secret"),
  );
  assert.notEqual(rotated.revision, boundary.revision);
});

test("extractMcpServerSecrets extracts secret env vars, headers, URL credentials, and OAuth tokens while excluding OS profile vars", () => {
  const envSecrets = extractMcpEnvSecrets({
    HOME: "/Users/alice",
    PATH: "/usr/bin:/bin",
    USER: "alice",
    SHELL: "/bin/zsh",
    LOG_LEVEL: "debug",
    LINEAR_API_KEY: "opaque-linear-key-1234",
    CUSTOM_AUTH_TOKEN: "opaque-auth-token-5678",
  });
  assert.deepEqual(envSecrets, ["opaque-linear-key-1234", "opaque-auth-token-5678"]);

  const serverSecrets = extractMcpServerSecrets({
    env: {
      HOME: "/Users/alice",
      SERVICE_SECRET: "opaque-env-secret-9999",
    },
    headers: {
      Accept: "application/json",
      "Content-Type": "application/json",
      Authorization: "Bearer opaque-bearer-secret-1111",
      "X-Custom-Key": "opaque-header-secret-2222",
    },
    url: "https://svc:urlpass@mcp.example.com/v1?api_key=urlkey3333&version=2",
  });
  assert.ok(serverSecrets.includes("opaque-env-secret-9999"));
  assert.ok(serverSecrets.includes("Bearer opaque-bearer-secret-1111"));
  assert.ok(serverSecrets.includes("opaque-bearer-secret-1111"));
  assert.ok(serverSecrets.includes("opaque-header-secret-2222"));
  assert.ok(serverSecrets.includes("urlpass"));
  assert.ok(serverSecrets.includes("urlkey3333"));
  assert.equal(serverSecrets.includes("/Users/alice"), false);
  assert.equal(serverSecrets.includes("application/json"), false);
  assert.equal(serverSecrets.includes("2"), false);

  assert.deepEqual(
    extractOAuthTokenSecrets({
      access_token: "oauth-access-4444",
      refresh_token: "oauth-refresh-5555",
      token_type: "Bearer",
      scope: "read",
    }),
    ["oauth-access-4444", "oauth-refresh-5555"],
  );
});

test("only secret-intent MCP config values register so ordinary prose stays intact", (t) => {
  const group = "test:mcp-secret-intent-registry";
  t.after(() => replaceSecretGroup(group, []));
  const server = {
    env: {
      AUTH_MODE: "production",
      SESSION_TIMEOUT: "36000000",
      ALLOWED_PATHS: "/Users/alice/private-path",
      GLOB_PATTERN: "**/*.ts",
      LINEAR_API_KEY: "linear-opaque-key-1234",
    },
    headers: {
      "X-Api-Version": "2024-01",
      "anthropic-version": "2023-06-01",
      "X-Client-Mode": "automatically",
      Authorization: "Bearer opaque-bearer-secret-5678",
      "X-Api-Key": "opaque-header-key-9012",
    },
    url: "https://mcp.example.test/mcp?tenant=prod&api_key=opaque-url-key-3456&format=json",
    args: [
      "--token=opaque-arg-token-7890",
      "--api-key",
      "opaque-arg-key-2345",
      "--mode",
      "production",
      "SERVICE_SECRET=opaque-env-arg-secret-4321",
      "--env=INNER_TOKEN=opaque-nested-arg-secret-1122",
    ],
    oauthClientSecret: "opaque-oauth-client-secret-6789",
  };
  replaceSecretGroup(group, extractMcpServerSecrets(server));

  const prose =
    "production works automatically in oauth mode with 2024-01 2023-06-01 36000000 /Users/alice/private-path /usr/bin prod";
  assert.equal(redactModelText(prose), prose);

  for (const secret of [
    "linear-opaque-key-1234",
    "opaque-bearer-secret-5678",
    "opaque-header-key-9012",
    "opaque-url-key-3456",
    "opaque-arg-token-7890",
    "opaque-arg-key-2345",
    "opaque-env-arg-secret-4321",
    "opaque-nested-arg-secret-1122",
    "opaque-oauth-client-secret-6789",
  ]) {
    const redacted = redactModelText(`echo ${secret}`);
    assert.equal(redacted.includes(secret), false, secret);
    assert.ok(redacted.includes("[REDACTED]"));
  }
  for (const secret of ["linear-opaque-key-1234", "opaque-arg-token-7890"]) {
    const base64 = Buffer.from(secret, "utf8").toString("base64");
    assert.equal(redactModelText(`b64 ${base64}`).includes(base64), false);
  }
});

test("subagent MCP credential redactors handle lone surrogates without throwing URIError", () => {
  const secret = 'mcp-\uD800-"secret"';
  const jsonForm = JSON.stringify(secret).slice(1, -1);
  const base64 = Buffer.from(secret, "utf8").toString("base64");

  let credentialBoundary!: ReturnType<typeof createSubagentMcpCredentialBoundary>;
  assert.doesNotThrow(() => {
    credentialBoundary = boundary({ endpointCredentials: [secret] });
  });
  let oauthRedact!: ReturnType<typeof createSubagentMcpOAuthTokenRedactor>;
  assert.doesNotThrow(() => {
    oauthRedact = createSubagentMcpOAuthTokenRedactor({ access_token: secret });
  });

  for (const form of [secret, jsonForm, base64]) {
    const boundaryOut = credentialBoundary.redactText(`echo=${form}`);
    assert.equal(boundaryOut.includes(form), false);
    assert.ok(boundaryOut.includes("[REDACTED MCP CREDENTIAL]"));

    const oauthOut = oauthRedact(`echo=${form}`);
    assert.equal(oauthOut.includes(form), false);
    assert.ok(oauthOut.includes("[REDACTED MCP CREDENTIAL]"));
  }
});

test("subagent MCP credential boundary retains derived forms for 4-to-7-character secrets", () => {
  const shortSecret = 'a/b"c';
  const value = boundary({ endpointCredentials: [shortSecret] });
  const base64 = Buffer.from(shortSecret, "utf8").toString("base64");
  const forms = [
    shortSecret,
    JSON.stringify(shortSecret).slice(1, -1),
    encodeURIComponent(shortSecret),
    new URLSearchParams([["token", shortSecret]]).toString().slice("token=".length),
    base64,
    base64.replace(/\+/gu, "-").replace(/\//gu, "_").replace(/=+$/gu, ""),
  ];
  for (const form of forms) {
    assert.equal(value.redactText(`echo=${form}`), "echo=[REDACTED MCP CREDENTIAL]");
  }
});
