import assert from "node:assert/strict";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { createSubagentAuthorityV2 } from "../authority-v2.js";
import { SUBAGENT_LSP_PREPASS_FEATURE_FLAG } from "../feature-flag.js";
import { resolveSubagentAcceptancePolicy } from "../subagent-acceptance-core.js";
import { evaluateSubagentAcceptanceGate } from "../subagent-acceptance-gate.js";
import { runSubagentChild } from "../subagent-child-runner.js";
import type { ResolvedModelRuntime } from "../../model-runtime-core.js";
import { MAX_LSP_FILE_BYTES, MAX_LSP_FILES } from "./lsp-prepass-core.js";
import {
  createLspJsonRpcFrameDecoder,
  FIXED_LSP_STANDARD_PATH,
  MAX_LSP_HEADER_BYTES,
  MAX_LSP_MESSAGE_BYTES,
  MAX_LSP_TOTAL_STDOUT_BYTES,
  resolveWorkspaceLspBinary,
  runWorkspaceLspPrepass,
  snapshotWorkspaceLspBaselineFile,
  type LspBaselineSnapshot,
} from "./lsp-prepass-io.js";

function makeTempWorkspace(t: test.TestContext): string {
  const dir = realpathSync(mkdtempSync(path.join(os.tmpdir(), "aiden-lsp-prepass-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

/**
 * Install a fake stdio Node JSON-RPC 2.0 LSP server inside
 * `<workspaceRoot>/node_modules/fake-lsp/server.mjs` symlinked at
 * `<workspaceRoot>/node_modules/.bin/typescript-language-server`.
 */
function installFakeWorkspaceLsp(workspaceRoot: string, scriptBody: string): string {
  const pkgDir = path.join(workspaceRoot, "node_modules", "fake-lsp");
  const binDir = path.join(workspaceRoot, "node_modules", ".bin");
  mkdirSync(pkgDir, { recursive: true });
  mkdirSync(binDir, { recursive: true });
  const target = path.join(pkgDir, "server.mjs");
  const binLink = path.join(binDir, "typescript-language-server");
  writeFileSync(target, `#!${process.execPath}\n${scriptBody}`, { mode: 0o755 });
  chmodSync(target, 0o755);
  symlinkSync(path.relative(binDir, target), binLink);
  return target;
}

const STANDARD_FAKE_LSP_SCRIPT = `
import fs from "node:fs";
import path from "node:path";

const envDumpPath = path.join(process.cwd(), ".lsp-env-dump.json");
const homeStat = process.env.HOME ? fs.statSync(process.env.HOME) : null;
fs.writeFileSync(envDumpPath, JSON.stringify({
  env: process.env,
  homeMode: homeStat ? (homeStat.mode & 0o777) : null,
  cwd: process.cwd(),
}));

let buf = Buffer.alloc(0);
const send = (obj) => {
  const body = Buffer.from(JSON.stringify(obj), "utf8");
  process.stdout.write("Content-Length: " + body.length + "\\r\\n\\r\\n");
  process.stdout.write(body);
};

// Emit > 16 KiB of stderr to ensure parent drains stderr without deadlocking.
process.stderr.write("stderr-noise\\n".repeat(2000));

function analyze(text) {
  const diags = [];
  const lines = text.split("\\n");
  lines.forEach((line, idx) => {
    if (line.includes("PREEXISTING_ERR")) {
      diags.push({
        range: { start: { line: idx, character: 0 } },
        severity: 1,
        code: 2322,
        source: "ts",
        message: "Pre-existing type mismatch.",
      });
    }
    if (line.includes("NEW_ERR")) {
      diags.push({
        range: { start: { line: idx, character: 4 } },
        severity: 1,
        code: 2304,
        source: "ts",
        message: "Cannot find symbol in /Users/alice/private/src/a.ts Bearer sk-ant-12345678901234567890123456",
      });
    }
    if (line.includes("NEW_WARN")) {
      diags.push({
        range: { start: { line: idx, character: 2 } },
        severity: 2,
        code: 6133,
        source: "ts",
        message: "Unused variable warning.",
      });
    }
  });
  return diags;
}

function handleMessage(msg) {
  if (msg.method === "initialize") {
    // Also send a server-to-client request to ensure client responds without stalling.
    send({ jsonrpc: "2.0", id: 99, method: "client/registerCapability", params: {} });
    send({ jsonrpc: "2.0", id: msg.id, result: { capabilities: { textDocumentSync: 1 } } });
    return;
  }
  if (msg.method === "textDocument/didOpen") {
    const doc = msg.params.textDocument;
    // Also publish an unsolicited diagnostic for an external unopened URI to verify URI scoping.
    send({
      jsonrpc: "2.0",
      method: "textDocument/publishDiagnostics",
      params: {
        uri: "file:///etc/passwd",
        version: 1,
        diagnostics: [{ range: { start: { line: 0, character: 0 } }, severity: 1, message: "External unsolicited blocker" }],
      },
    });
    send({
      jsonrpc: "2.0",
      method: "textDocument/publishDiagnostics",
      params: { uri: doc.uri, version: doc.version, diagnostics: analyze(doc.text) },
    });
    return;
  }
  if (msg.method === "textDocument/didChange") {
    const uri = msg.params.textDocument.uri;
    const version = msg.params.textDocument.version;
    const text = msg.params.contentChanges[0].text;
    send({
      jsonrpc: "2.0",
      method: "textDocument/publishDiagnostics",
      params: { uri, version, diagnostics: analyze(text) },
    });
    return;
  }
  if (msg.method === "shutdown") {
    send({ jsonrpc: "2.0", id: msg.id, result: null });
    return;
  }
  if (msg.method === "exit") {
    process.exit(0);
  }
}

process.stdin.on("data", (chunk) => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const idx = buf.indexOf("\\r\\n\\r\\n");
    if (idx === -1) break;
    const header = buf.subarray(0, idx).toString("ascii");
    const m = /Content-Length:\\s*(\\d+)/i.exec(header);
    if (!m) process.exit(1);
    const len = Number.parseInt(m[1], 10);
    if (buf.length < idx + 4 + len) break;
    const body = buf.subarray(idx + 4, idx + 4 + len).toString("utf8");
    buf = buf.subarray(idx + 4 + len);
    handleMessage(JSON.parse(body));
  }
});
`;

test("resolveWorkspaceLspBinary enforces node_modules containment and ignores ambient process.env.PATH", async (t) => {
  const workspace = makeTempWorkspace(t);
  const outsideDir = makeTempWorkspace(t);

  // Put an executable typescript-language-server on ambient process.env.PATH -> MUST be ignored.
  const ambientBin = path.join(outsideDir, "typescript-language-server");
  writeFileSync(ambientBin, `#!${process.execPath}\nprocess.exit(0);\n`, { mode: 0o755 });
  chmodSync(ambientBin, 0o755);

  const prevPath = process.env.PATH;
  process.env.PATH = `${outsideDir}:${prevPath ?? ""}`;
  t.after(() => {
    process.env.PATH = prevPath;
  });

  // With empty standardPathDirs and no workspace binary, must return undefined (never ambient PATH).
  const absent = await resolveWorkspaceLspBinary(workspace, { standardPathDirs: [] });
  assert.equal(absent, undefined);

  // Symlink escape from node_modules/.bin outside workspace -> MUST be rejected.
  mkdirSync(path.join(workspace, "node_modules", ".bin"), { recursive: true });
  const localBin = path.join(workspace, "node_modules", ".bin", "typescript-language-server");
  symlinkSync(ambientBin, localBin);
  const escapedOutside = await resolveWorkspaceLspBinary(workspace, { standardPathDirs: [] });
  assert.equal(escapedOutside, undefined);

  // Symlink escape from node_modules/.bin to workspace/scripts/ (outside node_modules/) -> MUST be rejected.
  rmSync(localBin);
  mkdirSync(path.join(workspace, "scripts"), { recursive: true });
  const repoScript = path.join(workspace, "scripts", "evil-lsp.mjs");
  writeFileSync(repoScript, `#!${process.execPath}\nprocess.exit(0);\n`, { mode: 0o755 });
  chmodSync(repoScript, 0o755);
  symlinkSync(repoScript, localBin);
  const escapedRepoScript = await resolveWorkspaceLspBinary(workspace, { standardPathDirs: [] });
  assert.equal(escapedRepoScript, undefined);

  // Valid symlink inside <realWorkspaceRoot>/node_modules/ -> accepted.
  rmSync(localBin);
  const realTarget = installFakeWorkspaceLsp(workspace, "process.exit(0);\n");
  const validLocal = await resolveWorkspaceLspBinary(workspace, { standardPathDirs: [] });
  assert.deepEqual(validLocal, { binaryPath: realTarget, source: "workspace" });

  // Fixed standardPathDirs fallback resolves when workspace binary is absent.
  rmSync(path.join(workspace, "node_modules"), { recursive: true, force: true });
  const fromStandard = await resolveWorkspaceLspBinary(workspace, {
    standardPathDirs: [outsideDir],
  });
  assert.deepEqual(fromStandard, { binaryPath: ambientBin, source: "standard_path" });
});

test("runWorkspaceLspPrepass diffs baseline vs post-edit, drops external URIs, isolates env, and cleans up 0700 HOME", async (t) => {
  const workspace = makeTempWorkspace(t);
  installFakeWorkspaceLsp(workspace, STANDARD_FAKE_LSP_SCRIPT);

  mkdirSync(path.join(workspace, "src"), { recursive: true });
  const existingFile = path.join(workspace, "src", "existing.ts");
  writeFileSync(existingFile, "const a = PREEXISTING_ERR;\n", "utf8");

  // Snapshot baseline BEFORE child edits.
  const baselineSnapshots = new Map<string, LspBaselineSnapshot>();
  baselineSnapshots.set(
    "src/existing.ts",
    await snapshotWorkspaceLspBaselineFile(workspace, "src/existing.ts"),
  );
  baselineSnapshots.set(
    "src/created.ts",
    await snapshotWorkspaceLspBaselineFile(workspace, "src/created.ts"),
  );
  assert.equal(baselineSnapshots.get("src/existing.ts")?.status, "existed");
  assert.equal(baselineSnapshots.get("src/created.ts")?.status, "missing");

  // Apply child edits: existing.ts keeps PREEXISTING_ERR and adds NEW_ERR + NEW_WARN; created.ts adds NEW_WARN only.
  writeFileSync(
    existingFile,
    "const a = PREEXISTING_ERR;\nconst b = NEW_ERR;\nconst c = NEW_WARN;\n",
    "utf8",
  );
  writeFileSync(path.join(workspace, "src", "created.ts"), "const w = NEW_WARN;\n", "utf8");

  // Put a canary secret in parent process.env to prove it is NEVER inherited by LSP child.
  const prevSecret = process.env.AIDEN_TEST_CANARY_SECRET;
  process.env.AIDEN_TEST_CANARY_SECRET = "super-secret-canary-token";
  t.after(() => {
    if (prevSecret === undefined) delete process.env.AIDEN_TEST_CANARY_SECRET;
    else process.env.AIDEN_TEST_CANARY_SECRET = prevSecret;
  });

  const result = await runWorkspaceLspPrepass({
    workspaceRoot: workspace,
    changedFiles: ["src/existing.ts", "src/created.ts", "README.md", "../outside.ts"],
    baselineSnapshots,
    settleMs: 30,
    standardPathDirs: [],
  });

  assert.equal(result.available, true);
  // Pre-existing line 1 error must be excluded; unsolicited file:///etc/passwd error must be dropped.
  assert.equal(result.blockers.length, 1);
  assert.equal(result.blockers[0]!.relativePath, "src/existing.ts");
  assert.equal(result.blockers[0]!.line, 2);
  assert.doesNotMatch(result.blockers[0]!.message, /\/Users\/alice/u);
  assert.doesNotMatch(result.blockers[0]!.message, /sk-ant-123456/u);
  assert.equal(result.blockerLines.length, 1);
  assert.ok(result.blockerLines[0]!.startsWith("src/existing.ts:2:5 [ts 2304] "));
  // Warnings are recorded as concerns, NOT blockers.
  assert.equal(result.concerns.length, 2);

  // Verify scrubbed env, 0o700 temp HOME, and unconditional cleanup in finally.
  const dump = JSON.parse(
    await import("node:fs").then((fs) =>
      fs.readFileSync(path.join(workspace, ".lsp-env-dump.json"), "utf8"),
    ),
  ) as { env: Record<string, string | undefined>; homeMode: number; cwd: string };
  assert.equal(dump.cwd, workspace);
  assert.equal(dump.env.PATH, FIXED_LSP_STANDARD_PATH);
  assert.equal(dump.env.NODE_ENV, "production");
  assert.equal(dump.env.LANG, "C");
  assert.equal(dump.env.AIDEN_TEST_CANARY_SECRET, undefined);
  assert.ok(dump.env.HOME);
  assert.equal(dump.env.TMPDIR, dump.env.HOME);
  assert.equal(dump.homeMode, 0o700);
  assert.equal(existsSync(dump.env.HOME), false, "ephemeral temp HOME must be removed in finally");
});

test("runWorkspaceLspPrepass skips symlinks (O_NOFOLLOW), oversized (>200 KiB) files, and caps at 32 files", async (t) => {
  const workspace = makeTempWorkspace(t);
  const outside = makeTempWorkspace(t);
  installFakeWorkspaceLsp(workspace, STANDARD_FAKE_LSP_SCRIPT);

  mkdirSync(path.join(workspace, "src"), { recursive: true });
  const externalSecret = path.join(outside, "secret.ts");
  writeFileSync(externalSecret, "const x = NEW_ERR;\n", "utf8");
  symlinkSync(externalSecret, path.join(workspace, "src", "linked.ts"));

  // Oversized file (> 200 KiB).
  writeFileSync(
    path.join(workspace, "src", "huge.ts"),
    `const x = NEW_ERR;\n// ${"a".repeat(MAX_LSP_FILE_BYTES + 1024)}\n`,
    "utf8",
  );

  const skippedResult = await runWorkspaceLspPrepass({
    workspaceRoot: workspace,
    changedFiles: ["src/linked.ts", "src/huge.ts"],
    settleMs: 20,
    standardPathDirs: [],
  });
  assert.equal(skippedResult.available, true);
  assert.equal(skippedResult.findings.length, 0);

  // Create 35 small TS files with NEW_ERR; only <= 32 may be inspected.
  const manyFiles: string[] = [];
  for (let i = 0; i < MAX_LSP_FILES + 3; i += 1) {
    const rel = `src/f${String(i).padStart(2, "0")}.ts`;
    writeFileSync(path.join(workspace, rel), "const x = NEW_ERR;\n", "utf8");
    manyFiles.push(rel);
  }
  const capped = await runWorkspaceLspPrepass({
    workspaceRoot: workspace,
    changedFiles: manyFiles,
    settleMs: 30,
    standardPathDirs: [],
  });
  assert.equal(capped.available, true);
  assert.equal(capped.blockers.length, MAX_LSP_FILES);
});

test("runWorkspaceLspPrepass returns available: false without spawning when binary absent or only non-TS files changed", async (t) => {
  const workspace = makeTempWorkspace(t);
  writeFileSync(path.join(workspace, "notes.txt"), "hello\n", "utf8");
  writeFileSync(path.join(workspace, "app.ts"), "const x = 1;\n", "utf8");

  const absentBinary = await runWorkspaceLspPrepass({
    workspaceRoot: workspace,
    changedFiles: ["app.ts"],
    standardPathDirs: [],
  });
  assert.equal(absentBinary.available, false);
  assert.deepEqual(absentBinary.findings, []);

  // Even when binary IS installed, non-TS/JS files never spawn LSP.
  installFakeWorkspaceLsp(workspace, STANDARD_FAKE_LSP_SCRIPT);
  const nonTs = await runWorkspaceLspPrepass({
    workspaceRoot: workspace,
    changedFiles: ["notes.txt", "README.md"],
    standardPathDirs: [],
  });
  assert.equal(nonTs.available, false);
  assert.equal(existsSync(path.join(workspace, ".lsp-env-dump.json")), false);
});

test("createLspJsonRpcFrameDecoder enforces header, Content-Length, and total stdout DoS bounds and survives malformed JSON / __proto__", () => {
  const messages: Record<string, unknown>[] = [];
  const errors: string[] = [];

  // Oversized header > 8 KiB
  const d1 = createLspJsonRpcFrameDecoder({
    onMessage: (m) => messages.push(m),
    onProtocolError: (e) => errors.push(e),
  });
  d1.push(Buffer.from("X-Pad: " + "a".repeat(MAX_LSP_HEADER_BYTES + 16), "ascii"));
  assert.equal(errors.length, 1);

  // Oversized Content-Length > 1 MiB rejected BEFORE buffering body
  const errors2: string[] = [];
  const d2 = createLspJsonRpcFrameDecoder({
    onMessage: () => undefined,
    onProtocolError: (e) => errors2.push(e),
  });
  d2.push(Buffer.from(`Content-Length: ${MAX_LSP_MESSAGE_BYTES + 1}\r\n\r\n`, "ascii"));
  assert.equal(errors2.length, 1);

  // Content-Length: 0 rejected
  const errors3: string[] = [];
  const d3 = createLspJsonRpcFrameDecoder({
    onMessage: () => undefined,
    onProtocolError: (e) => errors3.push(e),
  });
  d3.push(Buffer.from("Content-Length: 0\r\n\r\n", "ascii"));
  assert.equal(errors3.length, 1);

  // Total stdout > 4 MiB rejected
  const errors4: string[] = [];
  const d4 = createLspJsonRpcFrameDecoder(
    {
      onMessage: () => undefined,
      onProtocolError: (e) => errors4.push(e),
    },
    { maxTotalBytes: 64 },
  );
  d4.push(Buffer.alloc(65, 65));
  assert.equal(errors4.length, 1);
  assert.ok(MAX_LSP_TOTAL_STDOUT_BYTES === 4 * 1024 * 1024);

  // Malformed JSON and __proto__ payload do not crash or pollute Object.prototype
  const received: Record<string, unknown>[] = [];
  const errors5: string[] = [];
  const d5 = createLspJsonRpcFrameDecoder({
    onMessage: (m) => received.push(m),
    onProtocolError: (e) => errors5.push(e),
  });
  const badBody = Buffer.from("{not-json", "utf8");
  const protoBody = Buffer.from('{"__proto__":{"polluted":true},"jsonrpc":"2.0","id":1}', "utf8");
  d5.push(
    Buffer.concat([
      Buffer.from(`Content-Length: ${badBody.length}\r\n\r\n`, "ascii"),
      badBody,
      Buffer.from(`Content-Length: ${protoBody.length}\r\n\r\n`, "ascii"),
      protoBody,
    ]),
  );
  assert.equal(errors5.length, 0);
  assert.equal(received.length, 1);
  assert.equal(({} as Record<string, unknown>).polluted, undefined);
});

test("runWorkspaceLspPrepass escalates SIGTERM -> SIGKILL on stubborn process group and honors AbortSignal", async (t) => {
  const workspace = makeTempWorkspace(t);
  const pidDumpPath = path.join(workspace, ".stubborn-pids.json");
  const stubbornScript = `
import fs from "node:fs";
import { spawn } from "node:child_process";

// Ignore SIGTERM to exercise SIGTERM (250ms) -> SIGKILL (750ms) escalation.
process.on("SIGTERM", () => {});
const grandchild = spawn(process.execPath, ["-e", "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000);"], {
  stdio: "ignore",
});
fs.writeFileSync(${JSON.stringify(pidDumpPath)}, JSON.stringify({
  pid: process.pid,
  grandchildPid: grandchild.pid,
  home: process.env.HOME,
}));
setInterval(() => {}, 1000);
`;
  installFakeWorkspaceLsp(workspace, stubbornScript);
  writeFileSync(path.join(workspace, "hang.ts"), "export const x = 1;\n", "utf8");

  const timedOut = await runWorkspaceLspPrepass({
    workspaceRoot: workspace,
    changedFiles: ["hang.ts"],
    timeoutMs: 250,
    settleMs: 10,
    standardPathDirs: [],
  });
  assert.equal(timedOut.available, true);
  assert.equal(timedOut.truncated, true);
  assert.deepEqual(timedOut.blockers, []);

  const dump = JSON.parse(
    await import("node:fs").then((fs) => fs.readFileSync(pidDumpPath, "utf8")),
  ) as { pid: number; grandchildPid: number; home: string };
  assert.equal(existsSync(dump.home), false, "temp HOME must be cleaned up after timeout kill");
  // A killed process stays in the process table as a zombie until its parent
  // reaps it, and `kill(pid, 0)` still succeeds for one. The orphaned
  // grandchild is reparented to PID 1, which on some Linux runners reaps only
  // when the test command exits, so on Linux read its state from /proc: Z
  // (zombie) or X (dead) means it no longer runs. Elsewhere, or when /proc has
  // no entry for it, fall back to `kill(pid, 0)`.
  const isAlive = (pid: number): boolean => {
    if (process.platform === "linux") {
      let stat: string | undefined;
      try {
        stat = readFileSync(`/proc/${pid}/stat`, "utf8");
      } catch {
        stat = undefined;
      }
      if (stat !== undefined) {
        // The command name may hold spaces or parentheses; the state follows the last ")".
        const state = stat
          .slice(stat.lastIndexOf(")") + 2)
          .trim()
          .split(" ")[0];
        return state !== "Z" && state !== "X" && state !== "x";
      }
    }
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  };
  assert.equal(isAlive(dump.pid), false, "stubborn LSP parent must be killed");
  // The grandchild ignores SIGTERM, so only the group SIGKILL ends it, a
  // moment after the parent's exit.
  const grandchildDeadline = Date.now() + 2_000;
  while (isAlive(dump.grandchildPid) && Date.now() < grandchildDeadline) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  assert.equal(
    isAlive(dump.grandchildPid),
    false,
    "stubborn LSP grandchild in process group must be killed",
  );

  // AbortSignal cancels immediately and cleans up.
  const controller = new AbortController();
  const abortTimer = setTimeout(() => controller.abort(new Error("stop")), 120);
  const aborted = await runWorkspaceLspPrepass({
    workspaceRoot: workspace,
    changedFiles: ["hang.ts"],
    timeoutMs: 5_000,
    signal: controller.signal,
    standardPathDirs: [],
  });
  clearTimeout(abortTimer);
  assert.equal(aborted.truncated, true);
});

test("end-to-end: runSubagentChild snapshots baseline before write and acceptance gate rejects checked & verified on new LSP blockers", async (t) => {
  const workspace = makeTempWorkspace(t);
  installFakeWorkspaceLsp(workspace, STANDARD_FAKE_LSP_SCRIPT);
  mkdirSync(path.join(workspace, "src"), { recursive: true });
  const targetFile = path.join(workspace, "src", "feature.ts");
  writeFileSync(targetFile, "export const a = PREEXISTING_ERR;\n", "utf8");

  const runtime = {
    model: { id: "test-model", provider: "anthropic", contextWindow: 128_000 },
    providerId: "anthropic",
    apiKey: "test-key",
  } as unknown as ResolvedModelRuntime;

  const authority = createSubagentAuthorityV2({
    grantId: "grant-b3-1",
    treeRootId: "group-b3-1",
    runId: "run-b3-1",
    depth: 1,
    authorityRevision: 1,
    generationId: "gen-b3-1",
    chatId: "chat-b3-1",
    workspaceId: "ws-b3-1",
    workspaceRevision: "rev-1",
    ownerDocumentId: "doc-b3-1",
    providerFingerprint: "fp-p",
    modelFingerprint: "fp-m",
    contextRevision: "fresh",
    execution: "foreground",
    context: "fresh",
    thinkingLevel: "off",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      web: false,
      delegation: false,
      mcp: [],
    },
    budgets: {
      deadlineMs: 30_000,
      maxTurns: 10,
      maxToolCalls: 20,
      maxOutputChars: 100_000,
      maxTokens: 10_000,
      maxLaunches: 4,
      maxDepth: 2,
      maxActive: 4,
      maxQueued: 4,
      maxNetworkOperations: 10,
    },
    expiresAt: Date.now() + 60_000,
  });

  const makeRunnerInput = (
    nextFileText: string,
    overrides: Partial<Parameters<typeof runSubagentChild>[0]> = {},
  ): Parameters<typeof runSubagentChild>[0] => ({
    authority: {
      chatId: "chat-b3-1",
      workspaceId: "ws-b3-1",
      generationId: "gen-b3-1",
    },
    groupId: "group-b3-1",
    runId: "run-b3-1",
    childId: "child-b3-1",
    runtime,
    thinkingLevel: "off" as const,
    workspaceRoot: workspace,
    permission: "full" as const,
    inheritedCeiling: ["read_file"] as const,
    v2Authority: authority,
    context: { mode: "fresh" as const, revisionHash: "fresh", messages: [] },
    request: {
      role: "implementer" as const,
      label: "Edit feature.ts",
      task: "Update feature.ts",
    },
    prepareWorkspaceWriteApproval: () => ({
      beforeToolCall: async () => undefined,
      execute: async () => {
        writeFileSync(targetFile, nextFileText, "utf8");
        return {
          content: [{ type: "text" as const, text: "written" }],
          details: null,
        };
      },
      shutdown: async () => undefined,
    }),
    dependencies: {
      buildTools: async () => ({
        tools: [
          {
            name: "write_file",
            label: "write_file",
            description: "write",
            parameters: {} as never,
            execute: async () => ({
              content: [{ type: "text" as const, text: "ok" }],
              details: null,
            }),
          },
        ],
        outboundApprovalBindings: [],
        workspaceWriteApprovalBindings: [
          { toolName: "write_file" as const, operation: "write" as const },
        ],
        mcpMutationApprovalBindings: [],
        shellApprovalBindings: [],
      }),
      createChild: ({ tools }) => {
        const listeners: Array<(event: unknown) => void> = [];
        return {
          agent: {
            subscribe: (fn: (event: unknown) => void) => {
              listeners.push(fn);
              return () => undefined;
            },
          },
          prompt: async () => {
            const writeTool = tools.find((tool) => tool.name === "write_file");
            assert.ok(writeTool);
            await writeTool.execute("tc-1", { path: "src/feature.ts", content: nextFileText });
            const msg = {
              role: "assistant",
              model: runtime.model.id,
              stopReason: "stop",
              content: [{ type: "text", text: "Updated feature.\nACCEPTANCE: passed" }],
              usage: { input: 10, output: 10, cacheRead: 0, cacheWrite: 0, totalTokens: 20 },
            };
            for (const fn of listeners) {
              fn({ type: "message_end", message: msg });
            }
            return { kind: "completed" as const };
          },
          cancel: () => undefined,
          steer: async () => false,
        } as never;
      },
      runLspPrepass: (prepassInput) =>
        runWorkspaceLspPrepass({
          ...prepassInput,
          settleMs: 25,
          standardPathDirs: [],
        }),
    },
    ...overrides,
  });

  // 1. Introducing a NEW_ERR alongside PREEXISTING_ERR -> child returns 1 blocker; both checked & verified reject.
  const childWithBlocker = await runSubagentChild(
    makeRunnerInput("export const a = PREEXISTING_ERR;\nexport const b = NEW_ERR;\n"),
  );
  assert.equal(childWithBlocker.status, "completed");
  assert.equal(childWithBlocker.lspBlockerCount, 1);
  assert.equal(childWithBlocker.lspBlockers?.length, 1);
  assert.match(childWithBlocker.lspBlockers![0]!, /^src\/feature\.ts:2:5 \[ts 2304\]/u);
  assert.doesNotMatch(childWithBlocker.lspBlockers![0]!, /sk-ant-123456/u);

  const checkedPolicy = resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "foreground",
    capabilities: { workspaceWrite: true, shell: true },
    enabled: true,
  });
  const checkedRejected = await evaluateSubagentAcceptanceGate({
    policy: checkedPolicy,
    authority,
    childId: "child-b3-1",
    childLabel: "Edit feature.ts",
    originalTask: "Update feature.ts",
    childResult: childWithBlocker,
    workspaceRoot: workspace,
    runtime,
    thinkingLevel: "off",
    signal: new AbortController().signal,
  });
  assert.equal(checkedRejected.status, "rejected");
  assert.equal(checkedRejected.record.rejectionCode, "lsp_blockers");
  assert.equal(checkedRejected.record.blockerCount, 1);
  assert.equal(checkedRejected.result.status, "failed");
  assert.ok(checkedRejected.result.acceptanceBlockers?.[0]?.includes("src/feature.ts:2:5"));

  // Verified mode must ALSO reject before running host verify shell command.
  const verifiedPolicy = resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "foreground",
    capabilities: { workspaceWrite: true, shell: true },
    spec: {
      mode: "verified",
      explicit: true,
      verify: {
        command: "npm test",
        timeoutMs: 10_000,
        commandDigest: "0".repeat(64),
      },
      reviewRequired: false,
    },
    enabled: true,
  });
  const verifiedRejected = await evaluateSubagentAcceptanceGate({
    policy: verifiedPolicy,
    authority,
    childId: "child-b3-1",
    childLabel: "Edit feature.ts",
    originalTask: "Update feature.ts",
    childResult: childWithBlocker,
    workspaceRoot: workspace,
    runtime,
    thinkingLevel: "off",
    signal: new AbortController().signal,
    // Even without hostShell, verified fails fast on lsp_blockers rather than verify_unavailable.
  });
  assert.equal(verifiedRejected.status, "rejected");
  assert.equal(verifiedRejected.record.rejectionCode, "lsp_blockers");
  assert.ok(verifiedRejected.result.acceptanceBlockers?.[0]?.includes("src/feature.ts:2:5"));

  // Rollback switch: when LSP pre-pass is disabled, gate treats lspBlockerCount as 0 and accepts.
  const rollbackAccepted = await evaluateSubagentAcceptanceGate({
    policy: checkedPolicy,
    authority,
    childId: "child-b3-1",
    childLabel: "Edit feature.ts",
    originalTask: "Update feature.ts",
    childResult: childWithBlocker,
    workspaceRoot: workspace,
    runtime,
    thinkingLevel: "off",
    signal: new AbortController().signal,
    isLspPrepassEnabled: () => false,
  });
  assert.equal(rollbackAccepted.status, "accepted");
  assert.equal(rollbackAccepted.result.lspBlockerCount, undefined);

  // 2. Keeping only PREEXISTING_ERR + adding NEW_WARN (concern, not blocker) -> accepted!
  writeFileSync(targetFile, "export const a = PREEXISTING_ERR;\n", "utf8");
  const childOnlyWarning = await runSubagentChild(
    makeRunnerInput("export const a = PREEXISTING_ERR;\nexport const w = NEW_WARN;\n"),
  );
  assert.equal(childOnlyWarning.status, "completed");
  assert.equal(childOnlyWarning.lspBlockerCount, undefined);
  const checkedAccepted = await evaluateSubagentAcceptanceGate({
    policy: checkedPolicy,
    authority,
    childId: "child-b3-1",
    childLabel: "Edit feature.ts",
    originalTask: "Update feature.ts",
    childResult: childOnlyWarning,
    workspaceRoot: workspace,
    runtime,
    thinkingLevel: "off",
    signal: new AbortController().signal,
  });
  assert.equal(checkedAccepted.status, "accepted");

  // 3. Bot turns, acceptance: none, and AIDEN_SUBAGENT_LSP_PREPASS_ENABLED=0 never invoke runLspPrepass.
  let lspCalls = 0;
  const spyLsp: typeof runWorkspaceLspPrepass = async (arg) => {
    lspCalls += 1;
    return runWorkspaceLspPrepass({ ...arg, settleMs: 10, standardPathDirs: [] });
  };
  writeFileSync(targetFile, "export const a = PREEXISTING_ERR;\n", "utf8");
  const botInput = makeRunnerInput("export const b = NEW_ERR;\n", {
    policy: { timeLimit: "bot" },
  });
  botInput.dependencies = { ...botInput.dependencies, runLspPrepass: spyLsp };
  await runSubagentChild(botInput);
  assert.equal(lspCalls, 0);

  const noneAccInput = makeRunnerInput("export const b = NEW_ERR;\n", {
    request: {
      role: "implementer",
      label: "No acceptance",
      task: "Edit",
      acceptance: { mode: "none", explicit: true },
    },
  });
  noneAccInput.dependencies = { ...noneAccInput.dependencies, runLspPrepass: spyLsp };
  await runSubagentChild(noneAccInput);
  assert.equal(lspCalls, 0);

  const prevFlag = process.env[SUBAGENT_LSP_PREPASS_FEATURE_FLAG];
  process.env[SUBAGENT_LSP_PREPASS_FEATURE_FLAG] = "0";
  try {
    const disabledInput = makeRunnerInput("export const b = NEW_ERR;\n");
    disabledInput.dependencies = { ...disabledInput.dependencies, runLspPrepass: spyLsp };
    await runSubagentChild(disabledInput);
    assert.equal(lspCalls, 0);
  } finally {
    if (prevFlag === undefined) delete process.env[SUBAGENT_LSP_PREPASS_FEATURE_FLAG];
    else process.env[SUBAGENT_LSP_PREPASS_FEATURE_FLAG] = prevFlag;
  }

  // A writer without a standing shell grant never launches the workspace's language
  // server: running it would execute workspace code the writer could have replaced.
  const askInput = makeRunnerInput("export const b = NEW_ERR;\n", { permission: "ask" });
  askInput.dependencies = { ...askInput.dependencies, runLspPrepass: spyLsp };
  const askResult = await runSubagentChild(askInput);
  assert.equal(askResult.status, "completed");
  assert.equal(lspCalls, 0);
  assert.equal(askResult.lspBlockerCount, undefined);

  writeFileSync(targetFile, "export const a = PREEXISTING_ERR;\n", "utf8");
  const writeOnlyInput = makeRunnerInput("export const b = NEW_ERR;\n", {
    v2Authority: { ...authority, capabilities: { ...authority.capabilities, shell: false } },
  });
  writeOnlyInput.dependencies = { ...writeOnlyInput.dependencies, runLspPrepass: spyLsp };
  const writeOnlyResult = await runSubagentChild(writeOnlyInput);
  assert.equal(writeOnlyResult.status, "completed");
  assert.equal(lspCalls, 0);
  assert.equal(writeOnlyResult.lspBlockerCount, undefined);

  // 4. Denied write does NOT commit into changedFiles and never spawns LSP.
  const deniedInput = makeRunnerInput("export const b = NEW_ERR;\n", {
    prepareWorkspaceWriteApproval: () => ({
      beforeToolCall: async () => undefined,
      execute: async () => {
        throw new Error("User denied write.");
      },
      shutdown: async () => undefined,
    }),
  });
  deniedInput.dependencies = {
    ...deniedInput.dependencies,
    runLspPrepass: spyLsp,
    createChild: ({ tools }) => {
      const listeners: Array<(event: unknown) => void> = [];
      return {
        agent: {
          subscribe: (fn: (event: unknown) => void) => {
            listeners.push(fn);
            return () => undefined;
          },
        },
        prompt: async () => {
          const writeTool = tools.find((tool) => tool.name === "write_file");
          assert.ok(writeTool);
          await assert.rejects(() =>
            writeTool.execute("tc-deny", {
              path: "src/feature.ts",
              content: "export const b = NEW_ERR;\n",
            }),
          );
          const msg = {
            role: "assistant",
            stopReason: "stop",
            content: [{ type: "text", text: "Write was denied.\nACCEPTANCE: passed" }],
            usage: { input: 10, output: 10, cacheRead: 0, cacheWrite: 0, totalTokens: 20 },
          };
          for (const fn of listeners) fn({ type: "message_end", message: msg });
          return { kind: "completed" as const };
        },
        cancel: () => undefined,
        steer: async () => false,
      } as never;
    },
  };
  await runSubagentChild(deniedInput);
  assert.equal(lspCalls, 0);
});
