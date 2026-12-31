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

test("CommandOutputRedactor treats standalone CR outside key blocks as line boundaries and preserves CRLF inside PEM and PuTTY blocks", () => {
  // Standalone `\r` progress updates both within a chunk and across chunk boundaries.
  const crProgress = runStream([
    "Downloading 10%\rDownloading 20%\r",
    "Downloading 30% OPENAI_API_KEY=sk-proj-CRSECRET1234567890\r",
    "Downloading 100%\n",
  ]);
  assert.equal(
    crProgress,
    "Downloading 10%\rDownloading 20%\rDownloading 30% OPENAI_API_KEY=[REDACTED]\rDownloading 100%\n",
  );
  assert.equal(crProgress.includes("sk-proj-CRSECRET1234567890"), false);

  // CRLF inside PEM key blocks (including chunk boundary between `\r` and `\n`).
  const crlfPem = runStream([
    "before\r\n-----BEGIN RSA PRIVATE KEY-----\r",
    "\nMIIEowIBAAKCAQEAsecretPemLine1\r\n",
    "MIIEowIBAAKCAQEAsecretPemLine2\r\n",
    "-----END RSA PRIVATE KEY-----\r\nafter\r\n",
  ]);
  assert.equal(crlfPem, "before\r\n[REDACTED PRIVATE KEY]after\r\n");
  assert.equal(crlfPem.includes("secretPemLine1"), false);
  assert.equal(crlfPem.includes("secretPemLine2"), false);

  // CRLF inside PuTTY key blocks must not falsely terminate on a split `\r` + `\n` header.
  const crlfPutty = runStream([
    "header\r\nPuTTY-User-Key-File-2: ssh-rsa\r",
    "\nEncryption: none\r\n",
    "Private-Lines: 1\r\n",
    "secretPuttyBodyPayload\r\n",
    "\r\nvisible-after-putty\r\n",
  ]);
  assert.equal(crlfPutty, "header\r\n[REDACTED PRIVATE KEY]\n\r\nvisible-after-putty\r\n");
  assert.equal(crlfPutty.includes("Encryption: none"), false);
  assert.equal(crlfPutty.includes("secretPuttyBodyPayload"), false);
});

test("CommandOutputRedactor redacts split secrets across chunk boundaries past the sliding window", () => {
  // Exceed the 4,096-char sliding window with a long newline-free line, then split secrets across chunks.
  const prefix = `${"word ".repeat(900)}`; // 4,500 chars
  const splitToken = runStream([
    prefix.slice(0, 2500),
    `${prefix.slice(2500)}ghp_12345678`,
    "90abcdef123456 tail\n",
  ]);
  assert.equal(splitToken, `${prefix}[REDACTED] tail\n`);
  assert.equal(splitToken.includes("ghp_12345678"), false);

  const splitEnv = runStream([
    prefix.slice(0, 2500),
    `${prefix.slice(2500)}GITHUB_TOKEN=`,
    "super_secret_after_window\n",
  ]);
  assert.equal(splitEnv, `${prefix}GITHUB_TOKEN=[REDACTED]\n`);
  assert.equal(splitEnv.includes("super_secret_after_window"), false);

  // Even without whitespace in the prefix, a PEM header split past the sliding window is caught.
  const densePrefix = "x".repeat(4500);
  const splitPem = runStream([
    densePrefix.slice(0, 2500),
    `${densePrefix.slice(2500)}-----BEGIN RSA `,
    "PRIVATE KEY-----\nsecretBodyAfterLongLine\n-----END RSA PRIVATE KEY-----\ndone\n",
  ]);
  assert.equal(splitPem, `${densePrefix}[REDACTED PRIVATE KEY]\ndone\n`);
  assert.equal(splitPem.includes("secretBodyAfterLongLine"), false);
});

test("CommandOutputRedactor preserves active secret redaction across open-line compaction boundaries", () => {
  // Long env value spanning past MAX_OPEN_LINE_CHARS (4096) and continuing in subsequent chunks.
  const longEnvPrefix = "log: ";
  const longEnv = runStream([
    `${longEnvPrefix}OPENAI_API_KEY=${"a".repeat(2500)}`,
    "b".repeat(2000),
    "SECRET_TAIL_9999 done\n",
  ]);
  assert.equal(longEnv, `${longEnvPrefix}OPENAI_API_KEY=[REDACTED] done\n`);
  assert.equal(longEnv.includes("SECRET_TAIL_9999"), false);

  // Authorization: Bearer header starting before the carry window, with continuation in next chunk.
  const authPrefix = `${"x".repeat(3080)} `;
  const longAuth = runStream([
    `${authPrefix}Authorization: Bearer ${"e".repeat(1200)}`,
    "JWT_SIGNATURE_TAIL next\n",
  ]);
  assert.equal(longAuth, `${authPrefix}Authorization: [REDACTED] next\n`);
  assert.equal(longAuth.includes("JWT_SIGNATURE_TAIL"), false);

  // URL secret query param spanning past compaction with no spaces.
  const longUrl = runStream([
    `https://example.com/callback?token=${"t".repeat(4200)}`,
    "MORE_QUERY_SECRET&ok=1\n",
  ]);
  assert.equal(longUrl, "https://example.com/callback?token=***&ok=1\n");
  assert.equal(longUrl.includes("MORE_QUERY_SECRET"), false);

  // Compact JSON secret value without spaces spanning past compaction.
  const longJson = runStream([
    `{"a":1,"password":"${"p".repeat(4200)}`,
    'JSON_PASS_TAIL","ok":true}\n',
  ]);
  assert.equal(longJson, '{"a":1,"password":[REDACTED],"ok":true}\n');
  assert.equal(longJson.includes("JSON_PASS_TAIL"), false);

  // A secret straddling targetStart must not discard the carry window for a later split token.
  const straddlePrefix = `${"z".repeat(3095)} `;
  const afterStraddle = `${"y".repeat(600)} `;
  const straddle = runStream([
    `${straddlePrefix}Authorization: Bearer shorttok1234 ${afterStraddle}ghp_12345678`,
    "90abcdef123456 end\n",
  ]);
  assert.equal(
    straddle,
    `${straddlePrefix}Authorization: [REDACTED] ${afterStraddle}[REDACTED] end\n`,
  );
  assert.equal(straddle.includes("ghp_12345678"), false);
  assert.equal(straddle.includes("shorttok1234"), false);
});

test("CommandOutputRedactor scales linearly on 60 KB carriage-return and single-line streams", () => {
  const crChunks: string[] = [];
  for (let i = 0; i < 240; i += 1) {
    crChunks.push(`Progress ${String(i).padStart(4, "0")} ${"=".repeat(240)}\r`);
  }
  const crStart = performance.now();
  const crOut = runStream(crChunks);
  const crElapsedMs = performance.now() - crStart;
  assert.equal(
    crOut.length,
    crChunks.reduce((sum, c) => sum + c.length, 0),
  );
  assert.ok(
    crElapsedMs < 500,
    `expected 60 KB CR stream to stay bounded (< 500 ms), took ${crElapsedMs.toFixed(1)} ms`,
  );

  // Measure 8 KB vs 60 KB single-line stream to verify sliding-window linear scaling (no O(L^2) blowup).
  const singleChunks60k: string[] = [];
  for (let i = 0; i < 240; i += 1) {
    singleChunks60k.push(`item_${String(i).padStart(4, "0")} ${"a".repeat(245)}`);
  }
  const single8kStart = performance.now();
  runStream(singleChunks60k.slice(0, 32));
  const single8kMs = Math.max(1, performance.now() - single8kStart);

  const single60kStart = performance.now();
  const singleOut = runStream(singleChunks60k);
  const single60kMs = performance.now() - single60kStart;
  assert.equal(
    singleOut.length,
    singleChunks60k.reduce((sum, c) => sum + c.length, 0),
  );
  // 60 KB is 7.5x larger than 8 KB; quadratic would be ~56x, linear should be well under 25x.
  assert.ok(
    single60kMs < Math.max(1500, single8kMs * 25),
    `expected linear scaling on 60 KB single-line stream (8 KB: ${single8kMs.toFixed(1)} ms, 60 KB: ${single60kMs.toFixed(1)} ms)`,
  );
});

test("CommandOutputRedactor streams 512 KB dense base64 single-line output in linear time", () => {
  const denseLine = `const url="https://alice:secret@example.com/api",bundle="${"abcdef0123456789".repeat(32_000)}";\n`;
  const chunks: string[] = [];
  for (let i = 0; i < denseLine.length; i += 4096) {
    chunks.push(denseLine.slice(i, i + 4096));
  }
  const start = performance.now();
  const output = runStream(chunks);
  const elapsedMs = performance.now() - start;
  assert.equal(output.includes("alice:secret"), false);
  assert.ok(output.includes("https://***@example.com/api"));
  assert.equal(output.length, denseLine.length - "alice:secret".length + "***".length);
  assert.ok(
    elapsedMs < 500,
    `expected 512 KB dense single-line stream to complete rapidly (< 500 ms), took ${elapsedMs.toFixed(1)} ms`,
  );
});
