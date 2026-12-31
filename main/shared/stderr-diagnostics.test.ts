import assert from "node:assert/strict";
import test from "node:test";
import { replaceSecretGroup } from "./redaction.js";
import {
  createStderrDiagnosticFramer,
  DEFAULT_STDERR_MAX_BUFFER_BYTES,
  stripAnsi,
} from "./stderr-diagnostics.js";

test("stripAnsi removes CSI colors, OSC titles, and 2-byte escape sequences", () => {
  const input = "\x1b[31merror:\x1b[0m \x1b]0;window title\x07connected \x1bMdone";
  assert.equal(stripAnsi(input), "error: connected done");
});

test("stderr framer groups multiline JSON and Node util.inspect blocks and redacts secrets before emitting", (t) => {
  const group = "test:stderr-framer-secrets";
  const opaqueSecret = "mcp-opaque-stderr-secret-8842";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaqueSecret]);

  const records: string[] = [];
  const framer = createStderrDiagnosticFramer({
    onRecord: (record) => records.push(record),
  });

  // Chunked ANSI-colored JSON block containing braces inside a quoted string and an opaque secret.
  framer.push("\x1b[33m{\x1b[0m\n");
  framer.push(
    `  "level": "error",\n  "note": "brace } inside string",\n  "secret": "${opaqueSecret}",\n`,
  );
  framer.push('  "token": "Bearer supersecrettoken12345"\n}\n');

  // Node util.inspect style error object.
  framer.push("\x1b[31mMcpError [ERR_AUTH]: failed {\x1b[0m\n");
  framer.push("  status: 401,\n");
  framer.push("  url: 'https://alice:hunter2@api.example.com/v1?token=leak123'\n");
  framer.push("}\n");

  // Trailing incomplete line flushed on close.
  framer.push("trailing line without newline");
  framer.flush();

  assert.equal(records.length, 3);
  assert.equal(records[0]!.includes("\x1b["), false);
  assert.equal(records[0]!.includes(opaqueSecret), false);
  assert.equal(records[0]!.includes("supersecrettoken12345"), false);
  assert.ok(records[0]!.startsWith("{\n") && records[0]!.endsWith("\n}"));
  assert.ok(records[0]!.includes("brace } inside string"));

  assert.equal(records[1]!.includes("\x1b["), false);
  assert.equal(records[1]!.includes("hunter2"), false);
  assert.equal(records[1]!.includes("leak123"), false);
  assert.ok(
    records[1]!.startsWith("McpError [ERR_AUTH]: failed {\n") && records[1]!.endsWith("\n}"),
  );

  assert.equal(records[2], "trailing line without newline");
});

test("stderr framer enforces the 64 KiB buffer bound and recovers cleanly for subsequent records", () => {
  assert.equal(DEFAULT_STDERR_MAX_BUFFER_BYTES, 64 * 1024);
  const records: string[] = [];
  const framer = createStderrDiagnosticFramer({
    onRecord: (record) => records.push(record),
    maxBufferBytes: 1024,
  });

  // 1. Unbounded single line exceeding maxBufferBytes without newline.
  framer.push("a".repeat(2048));
  framer.push("\nrecovered line\n");

  // 2. Unclosed multiline block exceeding maxBufferBytes.
  framer.push("{\n");
  framer.push(`  "big": "${"b".repeat(1200)}"\n`);
  framer.push("}\n");
  framer.push("after block overflow\n");
  framer.flush();

  assert.ok(records.length >= 3);
  assert.ok(Buffer.byteLength(records[0]!, "utf8") <= 1024);
  assert.ok(records.includes("recovered line"));
  assert.ok(records.includes("after block overflow"));
});

test("stderr framer groups multiline PEM blocks and redacts before truncating oversized records", (t) => {
  const group = "test:stderr-framer-pem";
  const opaque = "stderr-framer-oversized-secret-7742";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaque]);

  const records: string[] = [];
  const framer = createStderrDiagnosticFramer({
    onRecord: (record) => records.push(record),
    maxBufferBytes: 512,
  });
  framer.push("-----BEGIN RSA PRIVATE KEY-----\n");
  framer.push("MIIEowIBAAKCAQEAprivatekeybody\n");
  framer.push("-----END RSA PRIVATE KEY-----\n");
  framer.push(`${"x".repeat(500)} ${opaque} tail\n`);
  framer.flush();

  assert.equal(records.length, 2);
  assert.equal(records[0]!.includes("MIIEowIBAAKCAQEAprivatekeybody"), false);
  assert.equal(records[0]!.includes("BEGIN RSA PRIVATE KEY"), false);
  assert.ok(records[0]!.includes("[redacted]"));
  assert.equal(records[1]!.includes("stderr-fram"), false);
  assert.ok(records[1]!.includes("[redacted]"));
  assert.ok(Buffer.byteLength(records[1]!, "utf8") <= 512);
});

test("stderr framer drops oversized PEM key bodies until the END line", () => {
  const records: string[] = [];
  const framer = createStderrDiagnosticFramer({
    onRecord: (record) => records.push(record),
    maxBufferBytes: 256,
  });
  framer.push("-----BEGIN PRIVATE KEY-----\n");
  framer.push(`${"MIIEowIBAAKCAQEA".repeat(30)}\n`);
  framer.push("MOREKEYMATERIAL\n");
  framer.push("-----END PRIVATE KEY-----\n");
  framer.push("after pem\n");
  framer.flush();

  assert.equal(
    records.some((record) => record.includes("MIIE")),
    false,
  );
  assert.equal(
    records.some((record) => record.includes("MOREKEY")),
    false,
  );
  assert.ok(records.includes("after pem"));
});

test("stderr framer survives lone-surrogate registered secrets and throwing redactors", (t) => {
  const group = "test:stderr-framer-lone-surrogate";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, ["lone-\uD800-surrogate-secret"]);

  const records: string[] = [];
  const framer = createStderrDiagnosticFramer({ onRecord: (record) => records.push(record) });
  assert.doesNotThrow(() => {
    framer.push("line with lone-\uD800-surrogate-secret\n");
    framer.push("next line\n");
    framer.flush();
  });
  assert.equal(records.length, 2);
  assert.equal(records.join("\n").includes("surrogate-secret"), false);
  assert.ok(records.includes("next line"));

  const throwing = createStderrDiagnosticFramer({
    onRecord: (record) => records.push(record),
    redact: () => {
      throw new Error("redaction failed");
    },
  });
  assert.doesNotThrow(() => {
    throwing.push("dropped record\n");
    throwing.push("dropped again\n");
    throwing.flush();
  });
});
