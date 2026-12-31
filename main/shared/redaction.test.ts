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
