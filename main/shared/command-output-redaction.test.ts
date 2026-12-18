import assert from "node:assert/strict";
import test from "node:test";
import { CommandOutputRedactor, redactCommandOutputLine } from "./command-output-redaction.js";

function runStream(chunks: readonly string[]): string {
  const redactor = new CommandOutputRedactor();
  let buffer = "";
  for (const chunk of chunks) {
    const step = redactor.push(chunk);
    if (step.kind === "append") {
      buffer += step.text;
    } else if (step.kind === "rewrite_suffix") {
      buffer = buffer.slice(0, Math.max(0, buffer.length - step.removeChars)) + step.text;
    }
  }
  return buffer;
}

test("redactCommandOutputLine redacts env vars, dotenv secrets, headers, bare tokens, and URL credentials", () => {
  const lines = [
    "OPENAI_API_KEY=sk-proj-AAAAAAAAAAAAAAAAAAAA",
    "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    "DB_PASSWORD=hunter2-super-secret",
    'export CLIENT_SECRET="top-secret-client-value"',
    "DATABASE_URL=postgres://admin:pa55word@db.internal:5432/prod",
    "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36",
    "curl https://alice:secretpass@api.example.com/v1?token=tok123&page=2",
    "token leaked directly: ghp_1234567890abcdef123456",
  ];
  const redacted = lines.map(redactCommandOutputLine).join("\n");
  for (const forbidden of [
    "sk-proj-AAAAAAAAAAAAAAAAAAAA",
    "wJalrXUtnFEMI",
    "hunter2-super-secret",
    "top-secret-client-value",
    "pa55word",
    "SflKxwRJSMeKKF2QT4fwpMeJf36",
    "secretpass",
    "tok123",
    "ghp_1234567890abcdef123456",
  ]) {
    assert.equal(redacted.includes(forbidden), false, `leaked secret fragment: ${forbidden}`);
  }
  assert.match(redacted, /OPENAI_API_KEY=\[REDACTED\]/u);
  assert.match(redacted, /DB_PASSWORD=\[REDACTED\]/u);
  assert.match(redacted, /https:\/\/\*\*\*@api\.example\.com\/v1\?token=\*\*\*&page=2/u);
  // Idempotent on already-redacted output.
  assert.equal(redactCommandOutputLine(redacted), redacted);
});

test("redactCommandOutputLine preserves ordinary non-secret command output", () => {
  const safeLines = [
    "PATH=/usr/local/bin:/usr/bin:/bin",
    "NODE_ENV=development",
    "PASS main/services/command-output-hub.test.ts (12ms)",
    "Token budget exceeded; retry with a smaller prompt.",
    "The password field is required.",
  ];
  for (const line of safeLines) {
    assert.equal(redactCommandOutputLine(line), line);
  }
});

test("CommandOutputRedactor redacts multiline PEM blocks even when split across arbitrary chunks or unclosed", () => {
  const splitPem = runStream([
    "before\n-----BEGIN OPENSSH ",
    "PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n",
    "MIIEpAIBAAKCAQEAsecretBodyLine2\n",
    "-----END OPENSSH ",
    "PRIVATE KEY-----\nafter\n",
  ]);
  assert.equal(splitPem, "before\n[REDACTED PRIVATE KEY]\nafter\n");
  assert.equal(splitPem.includes("b3BlbnNzaC1rZXktdjE"), false);
  assert.equal(splitPem.includes("secretBodyLine2"), false);

  const unclosedPem = runStream([
    "cat ~/.ssh/id_rsa | head -n 4\n",
    "-----BEGIN RSA PRIVATE KEY-----\n",
    "MIIEowIBAAKCAQEAleakedLine1\n",
    "MIIEowIBAAKCAQEAleakedLine2\n",
  ]);
  assert.equal(unclosedPem, "cat ~/.ssh/id_rsa | head -n 4\n[REDACTED PRIVATE KEY]\n");
  assert.equal(unclosedPem.includes("leakedLine1"), false);
  assert.equal(unclosedPem.includes("leakedLine2"), false);
});

test("CommandOutputRedactor redacts env assignments and bare tokens split across chunk boundaries", () => {
  const splitEnv = runStream(["GITHUB_TOKEN=", "super_secret_value_123\n", "ok\n"]);
  assert.equal(splitEnv, "GITHUB_TOKEN=[REDACTED]\nok\n");

  const splitToken = runStream(["found ghp_12345678", "90abcdef123456 in log\n"]);
  assert.equal(splitToken, "found [REDACTED] in log\n");
  assert.equal(splitToken.includes("ghp_12345678"), false);
});
