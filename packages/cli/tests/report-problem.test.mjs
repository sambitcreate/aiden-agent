// Behavioral tests for `aiden_report_problem` across Aiden CLI (`aiden run`,
// `aiden serve` inline extension, and CLI Bots): strictly draft-only with
// multi-pass redaction, bounded pre-filled GitHub URL, safe `gh` hint, and
// zero unapproved network or browser side effects.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import * as api from "../dist/parity-test-api.js";
import { callTool, reply, startFakeProvider } from "./fixtures/fake-provider.mjs";

const pkgDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cli = join(pkgDir, "dist", "app", "cli.js");

function extractExtensionPrompt(ext) {
  let beforeAgentStart;
  ext.factory({
    registerTool: () => {},
    on: (event, handler) => {
      if (event === "before_agent_start") beforeAgentStart = handler;
    },
  });
  assert.ok(beforeAgentStart, "expected before_agent_start prompt hook");
  return beforeAgentStart({ systemPrompt: "BASE" }).systemPrompt;
}

test("CLI report-problem tool runs in strict draft_only mode with redaction, bounded GitHub URL, and zero network calls", async () => {
  const originalFetch = globalThis.fetch;
  let fetchCalls = 0;
  globalThis.fetch = async () => {
    fetchCalls += 1;
    throw new Error("Unexpected network fetch during draft_only problem report");
  };
  try {
    const ext = api.createReportProblemInlineExtension({
      surface: "cli-serve",
      workspacePath: "/Users/alice/private-project",
      extraRedactPaths: ["/opt/daemon-state/daemon-chats", "/opt/symlink-work"],
      providerId: "openai",
      modelId: "gpt-5",
    });
    let registeredTool;
    ext.factory({
      registerTool: (tool) => {
        registeredTool = tool;
      },
      on: () => {},
    });
    assert.ok(registeredTool, "expected aiden_report_problem tool to be registered");
    assert.equal(registeredTool.name, "aiden_report_problem");

    const result = await registeredTool.execute(
      "call-1",
      {
        title: "Broken bundled file in CLI",
        category: "missing_bundled_file",
        severity: "high",
        summary:
          "Failed loading /Users/alice/private-project/secret.txt (alias /opt/symlink-work/secret.txt, state /opt/daemon-state/daemon-chats/s1) with OPENAI_API_KEY=sk-proj-secret1234567890abcd and alice@example.com",
        errorExcerpt: "Authorization: Bearer ghp_1234567890abcdefghij1234567890abcd",
      },
      new AbortController().signal,
    );
    assert.equal(fetchCalls, 0);
    const text = result.content.map((part) => part.text ?? "").join("\n");
    const parsed = JSON.parse(text);
    assert.equal(parsed.status, "draft_ready");
    assert.equal(parsed.targetRepo, "sambitcreate/aiden-agent");
    assert.match(
      parsed.prefilledIssueUrl,
      /^https:\/\/github\.com\/sambitcreate\/aiden-agent\/issues\/new\?/u,
    );
    assert.ok(
      parsed.prefilledIssueUrl.length <= 5_000,
      `URL exceeded bound: ${parsed.prefilledIssueUrl.length}`,
    );
    assert.match(parsed.ghCommandHint, /^gh issue create --repo sambitcreate\/aiden-agent /u);
    assert.doesNotMatch(text, /sk-proj-secret1234567890abcd/u);
    assert.doesNotMatch(text, /ghp_1234567890abcdefghij1234567890abcd/u);
    assert.doesNotMatch(text, /\/Users\/alice\/private-project/u);
    assert.doesNotMatch(text, /\/opt\/daemon-state\/daemon-chats/u);
    assert.doesNotMatch(text, /\/opt\/symlink-work/u);
    assert.doesNotMatch(text, /alice@example\.com/u);
  } finally {
    globalThis.fetch = originalFetch;
  }
});

test("CLI report-problem extension emits surface-accurate on-demand, direct, and Bot prompt wording", () => {
  const onDemandPrompt = extractExtensionPrompt(
    api.createReportProblemInlineExtension({
      surface: "cli-serve",
      onDemand: true,
    }),
  );
  assert.match(onDemandPrompt, /proactively load and call aiden_report_problem/u);

  const directPrompt = extractExtensionPrompt(
    api.createReportProblemInlineExtension({
      surface: "cli-serve",
      onDemand: false,
    }),
  );
  assert.match(directPrompt, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(directPrompt, /load and call aiden_report_problem/u);

  const botPrompt = extractExtensionPrompt(
    api.createReportProblemInlineExtension({
      surface: "cli-bot",
      onDemand: false,
      bot: true,
    }),
  );
  assert.match(botPrompt, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(botPrompt, /load and call aiden_report_problem/u);
  assert.match(botPrompt, /person-started and routine turns/u);
  assert.match(botPrompt, /peer, bridged, Bot-message, or self-introduction turns/u);
});

test("aiden run --json redacts custom AIDEN_RUN_API_KEY and symlinked workspace paths without network calls", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "aiden-cli-report-")));
  const home = join(root, "home");
  const agentDir = join(root, "agent");
  const work = join(root, "real-repo");
  const workLink = join(root, "symlink-alias");
  const temp = join(root, "tmp");
  for (const dir of [home, agentDir, work, temp]) mkdirSync(dir, { mode: 0o700 });
  symlinkSync(work, workLink);
  t.after(() => rmSync(root, { recursive: true, force: true }));

  const customRunSecret = "custom-aiden-run-secret-value-987654321";
  const provider = await startFakeProvider(t);
  api.atomicJson(join(agentDir, "models.json"), {
    providers: {
      fake: {
        api: "openai-completions",
        baseUrl: provider.baseUrl,
        apiKey: "$AIDEN_RUN_API_KEY",
        models: [
          { id: "plain", name: "Plain", reasoning: false, contextWindow: 32_000, maxTokens: 4_096 },
        ],
      },
    },
  });

  provider.steps.push(
    callTool("load_tools", { names: ["aiden_report_problem"] }),
    callTool("aiden_report_problem", {
      title: "CLI tool crash on startup",
      category: "broken_tool",
      summary: `Encountered crash using ghp_abcdefghijklmnopqrstuvwxyz123456 and key ${customRunSecret} in ${work}/file.ts and ${workLink}/file.ts and /Users/bob/app`,
    }),
    reply("Drafted the redacted Aiden Agent problem report with a pre-filled GitHub link."),
  );

  const env = {
    ...process.env,
    HOME: home,
    PWD: workLink,
    TMPDIR: temp,
    AIDEN_CODING_AGENT_DIR: agentDir,
    AIDEN_RUN_API_KEY: customRunSecret,
    PI_OFFLINE: "1",
  };
  delete env.AIDEN_HOOKS;
  delete env.AIDEN_CONFIG_DIR;

  const child = spawn(
    process.execPath,
    [cli, "run", "--provider", "fake", "--model", "plain", "--json"],
    { cwd: workLink, env, stdio: ["pipe", "pipe", "pipe"] },
  );
  let stdout = "";
  let stderr = "";
  child.stdout.setEncoding("utf8").on("data", (chunk) => {
    stdout += chunk;
  });
  child.stderr.setEncoding("utf8").on("data", (chunk) => {
    stderr += chunk;
  });
  child.stdin.end("Report a bug in Aiden CLI.");

  const { code } = await new Promise((resolveExit) =>
    child.once("close", (exitCode, signal) => resolveExit({ code: exitCode, signal })),
  );
  assert.equal(code, 0, `aiden run failed: ${stderr}`);

  const lines = stdout
    .trimEnd()
    .split("\n")
    .map((line) => JSON.parse(line));
  const toolResultEvent = lines.find(
    (entry) =>
      entry.type === "message_end" &&
      entry.message?.role === "toolResult" &&
      entry.message?.toolName === "aiden_report_problem",
  );
  assert.ok(toolResultEvent, "expected aiden_report_problem toolResult in JSON stream");
  const payloadText = toolResultEvent.message.content.map((p) => p.text ?? "").join("\n");
  const payload = JSON.parse(payloadText);
  assert.equal(payload.status, "draft_ready");
  assert.match(
    payload.prefilledIssueUrl,
    /^https:\/\/github\.com\/sambitcreate\/aiden-agent\/issues\/new\?/u,
  );
  assert.doesNotMatch(payloadText, /ghp_abcdefghijklmnopqrstuvwxyz123456/u);
  assert.equal(payloadText.includes(customRunSecret), false, "custom AIDEN_RUN_API_KEY leaked");
  assert.equal(
    decodeURIComponent(payload.prefilledIssueUrl).includes(customRunSecret),
    false,
    "custom AIDEN_RUN_API_KEY leaked in prefilledIssueUrl",
  );
  assert.equal(payloadText.includes(work), false, "canonical workspace path leaked");
  assert.equal(payloadText.includes(workLink), false, "symlink workspace path leaked");
  assert.doesNotMatch(payloadText, /\/Users\/bob\/app/u);

  const finalLine = lines.at(-1);
  assert.equal(finalLine.type, "aiden_result");
  assert.equal(finalLine.status, "completed");
});

test("folderless daemon chats use direct report-problem guidance and scrub daemon stateDir/root paths", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "aiden-daemon-report-")));
  const agentDir = join(root, "agent");
  const stateDir = join(root, "daemon-state");
  for (const dir of [agentDir, stateDir]) mkdirSync(dir, { mode: 0o700 });
  t.after(() => rmSync(root, { recursive: true, force: true }));

  const provider = await startFakeProvider(t);
  api.atomicJson(join(agentDir, "models.json"), {
    providers: {
      fake: {
        api: "openai-completions",
        baseUrl: provider.baseUrl,
        apiKey: "daemon-custom-provider-key-1234567890",
        models: [
          { id: "plain", name: "Plain", reasoning: false, contextWindow: 32_000, maxTokens: 4_096 },
        ],
      },
    },
  });

  const daemon = api.createDaemonChats(agentDir, { stateDir });
  t.after(() => daemon.stop());
  const folderlessId = api.workspaceId("");
  api.atomicJson(join(stateDir, "workspaces.json"), [
    { id: folderlessId, name: "No workspace", folderPath: "", access: "none" },
  ]);
  await daemon.chatStore.create({
    id: "chat-folderless",
    title: "Folderless",
    workspaceId: folderlessId,
  });

  provider.steps.push(
    callTool("aiden_report_problem", {
      title: "Folderless daemon chat defect",
      category: "bug",
      summary: `State dir ${stateDir}/daemon-chats/chat-folderless and key daemon-custom-provider-key-1234567890 must be scrubbed.`,
    }),
    reply("Drafted folderless report."),
  );

  const owner = {
    id: 0,
    documentId: "test-owner",
    isDestroyed: () => false,
    onInvalidated: () => () => {},
    send: () => {},
  };
  const lease = daemon.llmClient.beginChatTurn("chat-folderless", "chat-folderless", "test-owner");
  assert.ok(lease);
  try {
    await daemon.chatStore.appendMessage("chat-folderless", {
      role: "user",
      content: "Report a bug.",
    });
  } finally {
    lease.settleAsyncWork();
  }
  const started = await daemon.llmClient.start(
    "chat-folderless",
    {
      chatId: "chat-folderless",
      workspaceId: folderlessId,
      providerId: "fake",
      model: "plain",
      messages: [{ role: "user", content: "Report a bug." }],
    },
    owner,
    { usageSource: "chat" },
  );
  assert.equal(started, true);
  await daemon.llmClient.waitForChatIdle("chat-folderless");

  const firstReq = provider.requests[0];
  const systemText = (firstReq?.messages ?? [])
    .filter((m) => m.role === "system" || m.role === "developer")
    .map((m) => (typeof m.content === "string" ? m.content : JSON.stringify(m.content)))
    .join("\n");
  assert.match(systemText, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(systemText, /load and call aiden_report_problem/u);

  const secondReq = provider.requests[1];
  const toolResult = (secondReq?.messages ?? []).find((m) => m.role === "tool");
  assert.ok(toolResult, "expected tool result message sent back to model");
  const resultText =
    typeof toolResult.content === "string"
      ? toolResult.content
      : JSON.stringify(toolResult.content);
  assert.match(resultText, /"status":"draft_ready"/u);
  assert.equal(resultText.includes(stateDir), false, "daemon stateDir leaked in draft");
  assert.equal(
    resultText.includes("daemon-custom-provider-key-1234567890"),
    false,
    "daemon custom provider key leaked in draft",
  );
});
