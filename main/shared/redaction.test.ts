import assert from "node:assert/strict";
import test from "node:test";
import {
  createSecretRedactor,
  redactCredentialTokens,
  redactModelText,
  redactText,
  redactUrlCredentials,
  registerSecretValues,
  replaceSecretGroup,
} from "./redaction.js";

const MARK = "[x]";

test("redactCredentialTokens removes every known credential shape", () => {
  const secrets = [
    "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----",
    "Authorization: Bearer abc.def-123",
    "authorization: bearer: abc123",
    "Basic YWxpY2U6cGFzc3dvcmQ=",
    "api_key=s3cr3t",
    'access-token: "quoted-value"',
    '"password":"hunter2"',
    "secret = topsecret",
    "sk-proj-AAAAAAAAAAAAAAAAAAAA",
    "r8_ReplicateCredentialValue123456789",
    "gsk_GroqCredentialValue123456789",
    "pplx-PerplexityCredentialValue123456789",
    "ghp_AAAAAAAAAAAAAAAAAAAA",
    "github_pat_11AAAAAAAAAAAAAAAAAAAA",
    "xoxb-1234567890-abcdef",
    "AKIAABCDEFGHIJKLMNOP",
    "AIzaSyA-1234567890abcdefghij",
    "ya29.a0AbCdEf",
    "1//0gAbCdEfGhIjKlMnOpQrStUv",
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36",
  ];
  for (const secret of secrets) {
    const output = redactCredentialTokens(`before ${secret} after`, MARK);
    assert.ok(output.includes(MARK), `not redacted: ${secret}`);
    for (const fragment of [
      "b3BlbnNzaC1rZXktdjEAAAAA",
      "abc.def-123",
      "abc123",
      "YWxpY2U6cGFzc3dvcmQ=",
      "s3cr3t",
      "quoted-value",
      "hunter2",
      "topsecret",
      "AAAAAAAAAAAAAAAAAAAA",
      "abcdef",
      "ABCDEFGHIJKLMNOP",
      "1234567890abcdefghij",
      "a0AbCdEf",
      "0gAbCdEfGhIjKlMnOpQrStUv",
      "SflKxwRJSMeKKF2QT4fwpMeJf36",
    ]) {
      if (secret.includes(fragment))
        assert.equal(output.includes(fragment), false, `${fragment} leaked from ${secret}`);
    }
    assert.ok(output.startsWith("before ") && output.endsWith(" after"));
  }
});

test("redactCredentialTokens leaves ordinary prose and short look-alikes alone", () => {
  for (const text of [
    "The password field is required.",
    "Use sk-short or ghp_tiny in docs.",
    "AKIA is the access-key prefix.",
    "Token budget exceeded; retry with a smaller prompt.",
    "Your api key: ****d974 is invalid.",
  ]) {
    assert.equal(redactCredentialTokens(text, MARK), text);
  }
});

test("redactUrlCredentials masks userinfo and secret query values only", () => {
  assert.equal(
    redactUrlCredentials(
      "fatal: https://user:pa55@github.com/o/r.git?token=abc&ref=main&private_token=xyz",
    ),
    "fatal: https://***@github.com/o/r.git?token=***&ref=main&private_token=***",
  );
  assert.equal(
    redactUrlCredentials("ssh://git@host/repo and https://host/a?Signature=s1&KEY=k2&page=2"),
    "ssh://***@host/repo and https://host/a?Signature=***&KEY=***&page=2",
  );
  assert.equal(
    redactUrlCredentials(
      "https://bucket.s3.amazonaws.com/obj?X-Amz-Signature=deadbeef0123456789abcdef&sig=s9&apikey=k1&api_key=k2&signal=ok&design=3",
    ),
    "https://bucket.s3.amazonaws.com/obj?X-Amz-Signature=***&sig=***&apikey=***&api_key=***&signal=ok&design=3",
  );
  assert.equal(redactUrlCredentials("https://host/path?monkey=1"), "https://host/path?monkey=1");
});

test("runtime secret registry redacts raw, JSON-escaped, and URI-encoded opaque secrets and replaces stale groups", (t) => {
  const group = "test:redaction-registry-lifecycle";
  const secretV1 = 'opaque/secret"value+123&ok';
  const secretV2 = "rotated-opaque-credential-999";
  t.after(() => {
    replaceSecretGroup(group, []);
  });

  replaceSecretGroup(group, [secretV1]);
  const jsonForm = JSON.stringify(secretV1).slice(1, -1);
  const uriForm = encodeURIComponent(secretV1);
  const lowerUriForm = uriForm.toLowerCase();

  const sample = `raw=${secretV1} json="${jsonForm}" uri=${uriForm} lower=${lowerUriForm}`;
  const redacted = redactText(sample, { placeholder: MARK, redactUrls: false });
  assert.equal(redacted.includes(secretV1), false);
  assert.equal(redacted.includes(jsonForm), false);
  assert.equal(redacted.includes(uriForm), false);
  assert.equal(redacted.includes(lowerUriForm), false);
  assert.ok(redacted.includes(MARK));

  // Replacing the group drops stale secrets and indexes the new value.
  replaceSecretGroup(group, [secretV2]);
  assert.equal(
    redactText(`old ${secretV1} new ${secretV2}`, { placeholder: MARK }),
    `old ${secretV1} new ${MARK}`,
  );

  // Clearing the group removes all entries.
  replaceSecretGroup(group, []);
  assert.equal(
    redactText(`after clear ${secretV2}`, { placeholder: MARK }),
    `after clear ${secretV2}`,
  );
});

test("runtime secret registry ignores short values and common config literals", (t) => {
  const group = "test:redaction-ignored-literals";
  t.after(() => {
    replaceSecretGroup(group, []);
  });

  registerSecretValues(
    ["abc", "12", "", "   ", "true", "FALSE", "null", "None", "undefined", null, undefined],
    group,
  );
  const prose = "flag=true mode=false empty=null opt=none short=abc";
  assert.equal(redactModelText(prose), prose);
});

test("runtime secret registry covers base64/base64url forms and rejects common words", (t) => {
  const group = "test:redaction-forms";
  const secret = 'tok/a+b "quoted"-7788';
  t.after(() => {
    replaceSecretGroup(group, []);
  });
  replaceSecretGroup(group, [secret, "production", "automatically", "short"]);

  const base64 = Buffer.from(secret, "utf8").toString("base64");
  const base64url = base64.replace(/\+/gu, "-").replace(/\//gu, "_").replace(/=+$/gu, "");
  const sample = `b64=${base64} url=${base64url} prose=production automatically short`;
  const redacted = redactModelText(sample);
  assert.equal(redacted.includes(base64), false);
  assert.equal(redacted.includes(base64url), false);
  assert.ok(redacted.includes("production automatically short"));
});

test("registered lone-surrogate secrets never break redaction", (t) => {
  const group = "test:redaction-lone-surrogate";
  const secret = "surrogate-\uD800-secret-9911";
  t.after(() => {
    replaceSecretGroup(group, []);
  });
  assert.doesNotThrow(() => replaceSecretGroup(group, [secret]));
  assert.equal(redactModelText(`value ${secret}`).includes(secret), false);
});

test("unquoted keyed values keep ampersands unless a new query parameter starts", () => {
  assert.equal(redactCredentialTokens("password=p@ss&word", MARK), `password=${MARK}`);
  assert.equal(
    redactCredentialTokens("https://host/path?token=abc12345&page=2", MARK),
    `https://host/path?token=${MARK}&page=2`,
  );
});

test("unterminated PEM blocks are redacted through the last line", () => {
  const input = "error:\n-----BEGIN PRIVATE KEY-----\nMIIEprivatekeybody\n";
  const output = redactCredentialTokens(input, MARK);
  assert.equal(output.includes("BEGIN PRIVATE KEY"), false);
  assert.equal(output.includes("MIIEprivatekeybody"), false);
  assert.ok(output.includes(MARK));
});

test("createSecretRedactor is isolated from the global secret registry", (t) => {
  const group = "test:redaction-isolated-factory";
  const isolatedSecret = 'isolated/secret"value+42';
  const globalSecret = "global-registered-secret-8899";
  t.after(() => {
    replaceSecretGroup(group, []);
  });
  replaceSecretGroup(group, [globalSecret]);

  const redact = createSecretRedactor([isolatedSecret], { placeholder: "[ISOLATED]" });
  const uriForm = encodeURIComponent(isolatedSecret);
  const lowerUriForm = uriForm.replace(/%[0-9A-F]{2}/gu, (escape) => escape.toLowerCase());
  const sample = `raw=${isolatedSecret} uri=${uriForm} lower=${lowerUriForm} global=${globalSecret}`;
  const redacted = redact(sample);

  assert.equal(redacted.includes(isolatedSecret), false);
  assert.equal(redacted.includes(uriForm), false);
  assert.equal(redacted.includes(lowerUriForm), false);
  assert.ok(redacted.includes("[ISOLATED]"));
  // Isolated redactor does not read module-level secretGroups.
  assert.ok(redacted.includes(globalSecret));

  // Global redaction helpers are unaffected by the isolated closure's secrets.
  assert.equal(
    redactText(`keep ${isolatedSecret}`, { redactUrls: false }),
    `keep ${isolatedSecret}`,
  );
  assert.equal(redactModelText(`keep ${isolatedSecret}`), `keep ${isolatedSecret}`);
});

test("createSecretRedactor honors custom minFormLength for short secrets and derived forms", () => {
  const shortSecret = 'a/b"c';
  const jsonForm = JSON.stringify(shortSecret).slice(1, -1);
  const uriForm = encodeURIComponent(shortSecret);
  const queryForm = new URLSearchParams([["v", shortSecret]]).toString().slice(2);
  const base64 = Buffer.from(shortSecret, "utf8").toString("base64");
  const base64url = base64.replace(/\+/gu, "-").replace(/\//gu, "_").replace(/=+$/gu, "");

  // Default minFormLength (8) skips 5-character secrets.
  const defaultRedactor = createSecretRedactor([shortSecret], { placeholder: MARK });
  assert.equal(
    defaultRedactor(`echo=${shortSecret} b64=${base64}`),
    `echo=${shortSecret} b64=${base64}`,
  );

  // Custom minFormLength (4) retains all six forms for 4-to-7-character secrets while skipping < 4.
  const shortRedactor = createSecretRedactor([shortSecret, "abc"], {
    placeholder: MARK,
    minFormLength: 4,
  });
  for (const form of [shortSecret, jsonForm, uriForm, queryForm, base64, base64url]) {
    assert.equal(shortRedactor(`echo=${form}`), `echo=${MARK}`);
  }
  assert.equal(shortRedactor("keep abc"), "keep abc");
});

test("createSecretRedactor handles lone surrogates without throwing URIError", () => {
  const secret = 'surrogate-\uD800-"secret"';
  const jsonForm = JSON.stringify(secret).slice(1, -1);
  const base64 = Buffer.from(secret, "utf8").toString("base64");
  let redact!: (text: string) => string;
  assert.doesNotThrow(() => {
    redact = createSecretRedactor([secret], { placeholder: MARK, minFormLength: 4 });
  });
  for (const form of [secret, jsonForm, base64]) {
    const output = redact(`echo=${form}`);
    assert.equal(output.includes(form), false);
    assert.ok(output.includes(MARK));
  }
});

test("redactUrlCredentials matches the legacy URL userinfo regex across tricky and fuzzed inputs", () => {
  const legacyUrlUserinfo = /([a-z][a-z0-9+.-]*:\/\/)([^/@\s]+)@/giu;
  const legacyUrlSecretQuery =
    /([?&](?:access_token|auth|client_id|code|code_challenge|code_verifier|key|password|private_token|signature|state|token)=)[^&\s"'<>]+/giu;
  const legacyRedactUrlCredentials = (text: string, placeholder = "***"): string =>
    text
      .replace(legacyUrlUserinfo, (_match, scheme: string) => `${scheme}${placeholder}@`)
      .replace(legacyUrlSecretQuery, (_match, prefix: string) => `${prefix}${placeholder}`);

  const trickyCases = [
    "",
    "plain text without urls",
    "https://alice:secret@example.com/path",
    "HTTP://USER:PASS@EXAMPLE.COM/path",
    "http://user@host/foo?token=abc&ref=main",
    "123https://alice:pw@host.com",
    "a123https://alice:pw@host.com",
    "0+.-a1://alice:pw@host.com",
    "foo_https://alice:pw@host.com",
    ".https://alice:pw@host.com",
    "postgres+psycopg://u:p@db.internal:5432/app",
    "A-Z.0+9://u:p@h",
    "://u:p@host",
    "123://u:p@host",
    ".-+9://u:p@host",
    "a_1://u:p@host",
    "a 1://u:p@host",
    "https:/u:p@host",
    "https://@host",
    "a://@b",
    "https://a@b@host.com",
    "https://a/b@host.com",
    "https://a b@host.com",
    "https://a\tb@host.com",
    "https://a\nb@host.com",
    "https://a\rb@host.com",
    "https://a\vb@host.com",
    "https://a\fb@host.com",
    "https://a\u00a0b@host.com",
    "https://a\u1680b@host.com",
    "https://a\u2000b@host.com",
    "https://a\u2028b@host.com",
    "https://a\u2029b@host.com",
    "https://a\u202fb@host.com",
    "https://a\u3000b@host.com",
    "https://a\ufeffb@host.com",
    "\u017f://u:p@host.com",
    "\u212a://u:p@host.com",
    "http\u017f://u:p@host.com",
    "123\u212a://u:p@host.com",
    "https://😀:pass@host.com",
    "https://user\uD800:pass@host.com",
    "a://b://c@d",
    "https://a/b://c@d",
    "http://:://u@h",
    "http://:::://u@h",
    "a://u@b://v@h",
    "a://u@123://v@h",
    "a://u@a://v@h",
    "https://noat/path https://u:p@h",
    "foo://u1:p1@h1 bar://u2:p2@h2",
    "https://host/path?token=abc&password=def&monkey=1",
    "https://host/path?token=abc",
    "no-query token=abc",
    "only-question?token",
    `{"url":"https://alice:secret@example.com/api","blob":"${"abcdef0123456789".repeat(200)}"}`,
  ];

  for (const placeholder of ["***", "[REDACTED]", "$&$1$$"]) {
    for (const input of trickyCases) {
      assert.equal(
        redactUrlCredentials(input, placeholder),
        legacyRedactUrlCredentials(input, placeholder),
        `mismatch for placeholder=${placeholder} input=${JSON.stringify(input)}`,
      );
    }
  }

  // Deterministic fuzz over combinations of scheme chars, separators, whitespace, and query tokens.
  const alphabet = [
    "a",
    "Z",
    "0",
    "+",
    ".",
    "-",
    "_",
    ":",
    "/",
    "://",
    "@",
    " ",
    "\t",
    "\u00a0",
    "?",
    "&",
    "=",
    "token",
    "\u017f",
    "\u212a",
  ];
  let seed = 0x12345678;
  const nextInt = (max: number): number => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed % max;
  };
  for (let i = 0; i < 500; i += 1) {
    const len = 1 + nextInt(18);
    let sample = "";
    for (let j = 0; j < len; j += 1) {
      sample += alphabet[nextInt(alphabet.length)]!;
    }
    assert.equal(
      redactUrlCredentials(sample, "***"),
      legacyRedactUrlCredentials(sample, "***"),
      `fuzz mismatch on ${JSON.stringify(sample)}`,
    );
  }
});

test("redactUrlCredentials stays strictly linear on large scheme-valid blobs and repeated delimiters", () => {
  const blob64k = "abcdef0123456789".repeat(4096);
  const blob100k = "abcdef0123456789".repeat(6250);
  const payloads = [
    {
      label: "64KB minified JSON without URL",
      input: `{"data":"${blob64k}"}`,
      expected: `{"data":"${blob64k}"}`,
    },
    {
      label: "64KB minified JSON with embedded URL credentials",
      input: `{"url":"https://alice:secret@example.com/api","data":"${blob64k}"}`,
      expected: `{"url":"https://***@example.com/api","data":"${blob64k}"}`,
    },
    {
      label: "100KB single-line minified JS/base64",
      input: `const bundle="${blob100k}";`,
      expected: `const bundle="${blob100k}";`,
    },
    {
      label: "100KB single-line with trailing @ and no userinfo match",
      input: `@https://${blob100k}`,
      expected: `@https://${blob100k}`,
    },
    {
      label: "repeated scheme delimiters",
      input: `${"a://".repeat(10_000)}u:p@host`,
      expected: `${"a://".repeat(10_000)}***@host`,
    },
  ];

  for (const { label, input, expected } of payloads) {
    const start = performance.now();
    const actual = redactUrlCredentials(input);
    const elapsedMs = performance.now() - start;
    assert.equal(actual, expected, `${label}: output mismatch`);
    assert.ok(
      elapsedMs < 100,
      `${label}: expected linear-time redaction (< 100 ms), took ${elapsedMs.toFixed(2)} ms`,
    );
  }
});
