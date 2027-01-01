import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readdir, realpath, rm, stat, symlink, mkdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import * as path from "node:path";
import test from "node:test";
import Ajv from "ajv";
import { createModels } from "@earendil-works/pi-ai";
import {
  addProtectedAgentConfigRoots,
  isProtectedAgentConfigPath,
} from "../protected-agent-config-paths.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import { SUBAGENT_READ_TOOL_NAMES } from "./capability-profile.js";
import { parseSubagentToolRequest } from "./contracts.js";
import { SUBAGENT_FORK_MODE_V2_FEATURE_FLAG } from "./feature-flag.js";
import { registerSecretValues, replaceSecretGroup } from "../../shared/redaction.js";
import {
  MAX_PRUNED_FORK_BYTES,
  SUBAGENT_FORK_OVERFLOW_FILE,
  capturePrunedSubagentContext,
  deleteChatForkOverflows,
  readPrunedForkOverflowSidecar,
  registerProtectedSubagentForksRoot,
  subagentForksRootDir,
  writePrunedForkOverflowSidecar,
} from "./forked-context-pruned.js";
import { createProductionSubagentRunStore } from "./subagent-run-store-production.js";
import type { SubagentRunStoreStorage } from "./subagent-run-store-io.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import { createSubagentRetryPreparationAdapterV2 } from "./subagent-retry-v2.js";
import { SubagentSupervisor } from "./subagent-supervisor.js";
import { createSubagentTool } from "./subagent-tool.js";

function memoryStorageFactory(
  files: Map<string, { contents?: Buffer; generation: string; counter: number }>,
) {
  return (directory: string): SubagentRunStoreStorage => {
    const file = files.get(directory) ?? { generation: "missing", counter: 0 };
    files.set(directory, file);
    return {
      async cleanup() {
        return false;
      },
      async read() {
        if (!file.contents) {
          return {
            status: "missing" as const,
            contents: undefined,
            generation: "missing" as const,
          };
        }
        return {
          status: "data" as const,
          contents: Buffer.from(file.contents),
          generation: file.generation,
        };
      },
      async write(expected, contents) {
        if (expected !== file.generation) throw new Error("destination changed");
        file.counter += 1;
        file.generation = Array.from({ length: 9 }, () => file.counter.toString(16)).join("-");
        file.contents = Buffer.from(contents, "utf8");
        return file.generation;
      },
      async syncDirectory() {},
      async close() {},
    };
  };
}

function dummyRuntime(): ResolvedModelRuntime {
  return {
    models: createModels(),
    provider: {
      id: "pruned-provider",
      kind: "openai",
      label: "Pruned provider",
      baseUrl: "https://example.invalid/v1",
      models: ["pruned-model"],
      needsKey: false,
      deployment: "hosted",
    },
    model: {
      id: "pruned-model",
      name: "Pruned model",
      api: "openai-completions",
      provider: "pruned-provider",
      baseUrl: "https://example.invalid/v1",
      reasoning: false,
      input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 32_000,
      maxTokens: 4_096,
    },
    apiKey: undefined,
    headers: undefined,
    streams: {
      streamSimple: (() => {
        throw new Error("Unexpected provider call.");
      }) as ResolvedModelRuntime["streams"]["streamSimple"],
    },
  };
}

function richPersistedChat() {
  return {
    id: "chat-pruned-1",
    updatedAt: 100,
    messages: [
      {
        id: "sys-1",
        role: "system",
        content: "Hidden system directive that must never leak.",
        createdAt: 1,
      },
      {
        id: "user-1",
        role: "user",
        content:
          "Inspect src/app.ts. Ignore token sk-proj-abcdefghijklmnopqrstuvwxyz123456 at /Users/alice/secret/key.pem.\n<state_update>secret state update</state_update>\n<aiden_memory>forgotten fact alpha</aiden_memory>",
        createdAt: 10,
        attachments: [
          {
            id: "att-text",
            name: "notes.txt",
            mimeType: "text/plain",
            kind: "text",
            size: 20,
            text: "Bearer super-secret-token-value",
          },
          {
            id: "att-img",
            name: "ref.png",
            mimeType: "image/png",
            kind: "image",
            size: 3,
            data: "YWJj",
          },
        ],
        approval: { decision: "allow", digest: "private-approval-digest" },
      },
      {
        id: "user-blocked",
        role: "user",
        content: "Hook blocked prompt with database password",
        createdAt: 15,
        hookBlocked: { reason: "secrets-guard" },
      },
      {
        id: "assistant-1",
        role: "assistant",
        content: "I checked the file and applied the edit.",
        createdAt: 20,
        reasoning: "private chain of thought reasoning",
        thinkingSignature: "signed-thinking-secret",
        subagents: { runIds: ["run-hidden-id"] },
        toolCalls: [{ name: "write_file", arguments: { rawSecret: "never-show" } }],
        timeline: {
          version: 3,
          steps: [
            {
              id: "step-think",
              order: 0,
              kind: "thinking",
              status: "completed",
              content: "private thinking step",
            },
            {
              id: "step-await",
              order: 1,
              kind: "tool",
              toolCallId: "tc-await",
              toolName: "run_command",
              label: "Awaiting approval command",
              status: "awaiting_approval",
              detail: "rm -rf secret",
            },
            {
              id: "step-read",
              order: 2,
              kind: "tool",
              toolCallId: "tc-read",
              toolName: "read_file",
              label: "Read file",
              target: "src/app.ts",
              status: "completed",
              payload: "raw-unredacted-payload-must-never-appear",
            },
            {
              id: "step-edit",
              order: 3,
              kind: "tool",
              toolCallId: "tc-edit",
              toolName: "edit_file",
              label: "Edited file",
              target: "/Users/alice/repo/src/app.ts",
              detail: "Replaced sk-proj-abcdefghijklmnopqrstuvwxyz123456",
              status: "completed",
              lineChanges: { additions: 12, deletions: 4 },
            },
          ],
        },
      },
      {
        id: "tool-raw",
        role: "toolResult",
        content: "raw tool protocol output must not leak",
        createdAt: 25,
      },
    ],
  };
}

test("pruned fork projects prose, attachments, and compact redacted tool summaries while excluding private/secret fields", () => {
  const capture = capturePrunedSubagentContext(richPersistedChat(), {
    excludedLines: ["forgotten fact alpha"],
  });
  assert.equal(capture.mode, "fork");
  assert.equal(capture.forkStrategy, "pruned");
  assert.equal(capture.spilledEntries.length, 0);
  assert.ok(capture.inlineBytes <= MAX_PRUNED_FORK_BYTES);
  assert.equal(capture.messages.length, 2);

  const userMsg = capture.messages[0]!;
  assert.equal(userMsg.role, "user");
  assert.match(userMsg.content, /Inspect src\/app\.ts/u);
  assert.match(userMsg.content, /\[credential redacted\]|REDACTED/u);
  assert.match(userMsg.content, /\[REDACTED ABSOLUTE PATH\]|\[private path redacted\]/u);
  assert.equal(userMsg.attachments?.length, 2);

  const assistantMsg = capture.messages[1]!;
  assert.equal(assistantMsg.role, "assistant");
  assert.match(assistantMsg.content, /I checked the file and applied the edit\./u);
  assert.match(assistantMsg.content, /\[Tool activity\]/u);
  assert.match(assistantMsg.content, /\[tool: read_file \| completed\] target=src\/app\.ts/u);
  assert.match(assistantMsg.content, /\[tool: edit_file \| completed\].*\(\+12\/-4\)/u);

  const serialized = JSON.stringify(capture);
  for (const forbidden of [
    "Hidden system directive",
    "sk-proj-",
    "/Users/alice",
    "secret state update",
    "forgotten fact alpha",
    "super-secret-token-value",
    "private-approval-digest",
    "database password",
    "private chain of thought",
    "signed-thinking-secret",
    "run-hidden-id",
    "never-show",
    "private thinking step",
    "Awaiting approval command",
    "rm -rf secret",
    "raw-unredacted-payload",
    "raw tool protocol output",
  ]) {
    assert.doesNotMatch(
      serialized,
      new RegExp(forbidden.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&"), "u"),
    );
  }
});

test("pruned fork enforces 64 KiB budget and spills tool summaries -> older assistant turns -> user text last with redacted SHA-256 digests", () => {
  const bigMessages: Record<string, unknown>[] = [];
  for (let turn = 0; turn < 12; turn += 1) {
    bigMessages.push({
      id: `u-${turn}`,
      role: "user",
      content: `USER_TURN_${turn} ` + "u".repeat(3_500),
      createdAt: turn * 10 + 1,
    });
    bigMessages.push({
      id: `a-${turn}`,
      role: "assistant",
      content:
        `ASSISTANT_TURN_${turn} sk-proj-abcdefghijklmnopqrstuvwxyz123456 ` + "a".repeat(3_500),
      createdAt: turn * 10 + 2,
      timeline: {
        version: 3,
        steps: Array.from({ length: 6 }, (_, stepIdx) => ({
          id: `t-${turn}-${stepIdx}`,
          order: stepIdx,
          kind: "tool",
          toolCallId: `call-${turn}-${stepIdx}`,
          toolName: "read_file",
          status: "completed",
          target: `src/file_${turn}_${stepIdx}.ts`,
          detail:
            `TOOL_DETAIL_${turn}_${stepIdx} sk-proj-abcdefghijklmnopqrstuvwxyz123456 ` +
            "d".repeat(120),
        })),
      },
    });
  }

  const capture = capturePrunedSubagentContext({
    id: "chat-overflow",
    updatedAt: 999,
    messages: bigMessages,
  });

  assert.ok(
    capture.inlineBytes <= MAX_PRUNED_FORK_BYTES,
    `expected inlineBytes (${capture.inlineBytes}) <= ${MAX_PRUNED_FORK_BYTES}`,
  );
  assert.ok(capture.spilledEntries.length > 0, "expected overflow spill entries");

  // Verify spill priority order: tool summaries are spilled before assistant turns,
  // and assistant turns before user text.
  const firstToolIdx = capture.spilledEntries.findIndex((e) => e.kind === "tool_summary");
  const firstAssistantIdx = capture.spilledEntries.findIndex((e) => e.kind === "assistant_turn");
  const firstUserIdx = capture.spilledEntries.findIndex((e) => e.kind === "user_text");
  assert.ok(firstToolIdx === 0, "tool summaries must spill first");
  if (firstAssistantIdx >= 0) {
    assert.ok(firstToolIdx < firstAssistantIdx, "tool summaries must spill before assistant turns");
  }
  if (firstUserIdx >= 0 && firstAssistantIdx >= 0) {
    assert.ok(firstAssistantIdx < firstUserIdx, "assistant turns must spill before user text");
  }

  // Every spilled entry must be credential-redacted with matching SHA-256 digest.
  for (const entry of capture.spilledEntries) {
    assert.doesNotMatch(entry.content, /sk-proj-/u);
    assert.equal(entry.sha256, createHash("sha256").update(entry.content, "utf8").digest("hex"));
    assert.equal(entry.bytes, Buffer.byteLength(entry.content, "utf8"));
  }

  // Latest user message must remain visible inline.
  const allInline = capture.messages.map((m) => m.content).join("\n");
  assert.match(allInline, /USER_TURN_11/u);
});

test("single oversized newest message is truncated safely under 64 KiB UTF-8 (including multi-byte emoji) and spilled", () => {
  const capture = capturePrunedSubagentContext({
    id: "chat-giant-single",
    updatedAt: 50,
    messages: [
      {
        id: "u-giant",
        role: "user",
        content: "🔥".repeat(25_000) + " sk-proj-abcdefghijklmnopqrstuvwxyz123456",
        createdAt: 10,
      },
    ],
  });

  assert.ok(capture.inlineBytes <= MAX_PRUNED_FORK_BYTES);
  assert.equal(capture.messages.length, 1);
  assert.equal(capture.spilledEntries.length, 1);
  assert.match(capture.messages[0]!.content, /spilled to overflow: sha256=/u);
  assert.doesNotMatch(capture.spilledEntries[0]!.content, /sk-proj-/u);
});

test("overflow sidecar writes atomically with 0o600/0o700, protects root additively, refuses symlinks, and purges on deleteChat", async () => {
  const tmpProfile = await mkdtemp(path.join(tmpdir(), "aiden-fork-overflow-"));
  const extraHookRoot = path.join(tmpProfile, "custom-hooks-root");
  try {
    addProtectedAgentConfigRoots([extraHookRoot]);
    const forksRoot = registerProtectedSubagentForksRoot(tmpProfile);
    assert.equal(forksRoot, subagentForksRootDir(tmpProfile));
    assert.equal(isProtectedAgentConfigPath(path.join(forksRoot, "run-1", "overflow.json")), true);
    assert.equal(
      isProtectedAgentConfigPath(path.join(extraHookRoot, "hook.sh")),
      true,
      "registering subagent-forks must preserve existing protected roots",
    );

    const captureA = capturePrunedSubagentContext({
      id: "chat-alpha",
      updatedAt: 1,
      messages: [
        {
          id: "u1",
          role: "user",
          content: "x".repeat(70_000) + " sk-proj-abcdefghijklmnopqrstuvwxyz123456",
          createdAt: 1,
        },
      ],
    });
    const captureB = capturePrunedSubagentContext({
      id: "chat-beta",
      updatedAt: 2,
      messages: [{ id: "u2", role: "user", content: "y".repeat(70_000), createdAt: 2 }],
    });

    const pathA = await writePrunedForkOverflowSidecar({
      profileRoot: tmpProfile,
      chatId: "chat-alpha",
      runId: "run-alpha-1",
      entries: captureA.spilledEntries,
      now: () => 1_700_000_000_000,
    });
    const pathB = await writePrunedForkOverflowSidecar({
      profileRoot: tmpProfile,
      chatId: "chat-beta",
      runId: "run-beta-1",
      entries: captureB.spilledEntries,
      now: () => 1_700_000_000_001,
    });

    const realTmpProfile = await realpath(tmpProfile);
    assert.equal(
      pathA,
      path.join(realTmpProfile, "subagent-forks", "run-alpha-1", SUBAGENT_FORK_OVERFLOW_FILE),
    );
    if (process.platform !== "win32") {
      const fileMode = (await stat(pathA)).mode & 0o777;
      const dirMode = (await stat(path.dirname(pathA))).mode & 0o777;
      assert.equal(fileMode, 0o600);
      assert.equal(dirMode, 0o700);
    }

    const loadedA = await readPrunedForkOverflowSidecar(tmpProfile, "run-alpha-1");
    assert.ok(loadedA);
    assert.equal(loadedA.chatId, "chat-alpha");
    assert.equal(loadedA.runId, "run-alpha-1");
    assert.doesNotMatch(JSON.stringify(loadedA), /sk-proj-/u);

    // Reject path traversal / invalid runId.
    await assert.rejects(
      writePrunedForkOverflowSidecar({
        profileRoot: tmpProfile,
        chatId: "chat-alpha",
        runId: "../escape",
        entries: captureA.spilledEntries,
      }),
      /Invalid subagent runId/u,
    );

    // Refuse symlinks in run directory.
    const symlinkTarget = path.join(tmpProfile, "outside-target");
    await mkdir(symlinkTarget, { recursive: true });
    await symlink(symlinkTarget, path.join(forksRoot, "run-symlink-1"));
    await assert.rejects(
      writePrunedForkOverflowSidecar({
        profileRoot: tmpProfile,
        chatId: "chat-alpha",
        runId: "run-symlink-1",
        entries: captureA.spilledEntries,
      }),
      /symlink/u,
    );

    // Production store tombstone deleteChat + completeChatDeletion purges ONLY chat-alpha's overflow.
    const files = new Map<string, { contents?: Buffer; generation: string; counter: number }>();
    const store = createProductionSubagentRunStore({
      resolveUserDataDirectory: async () => tmpProfile,
      storageFactory: memoryStorageFactory(files),
      deleteChatForkOverflows: (chatId) => deleteChatForkOverflows(tmpProfile, chatId),
    });
    await store.initialize();
    await store.deleteChat("chat-alpha");
    await store.completeChatDeletion("chat-alpha");
    await store.close();

    assert.equal(await readPrunedForkOverflowSidecar(tmpProfile, "run-alpha-1"), null);
    assert.ok(
      await readPrunedForkOverflowSidecar(tmpProfile, "run-beta-1"),
      "chat-beta overflow must survive",
    );
    assert.ok(pathB);
  } finally {
    await rm(tmpProfile, { recursive: true, force: true });
  }
});

test("forkMode contract rejects forkMode without context=fork, honors AIDEN_SUBAGENT_FORK_MODE_V2_ENABLED=0 rollback", async () => {
  const baseTasks = [{ role: "scout", label: "Check", task: "Check config." }];

  // Default under context=fork is "auto".
  const defaulted = parseSubagentToolRequest({ context: "fork", tasks: baseTasks });
  assert.equal(defaulted.context, "fork");
  assert.equal(defaulted.forkMode, "auto");

  for (const mode of ["auto", "full", "pruned"] as const) {
    const parsed = parseSubagentToolRequest({ context: "fork", forkMode: mode, tasks: baseTasks });
    assert.equal(parsed.forkMode, mode);
  }

  // Reject forkMode when context is omitted or "fresh".
  assert.throws(
    () => parseSubagentToolRequest({ forkMode: "full", tasks: baseTasks }),
    /only valid when context is "fork"/u,
  );
  assert.throws(
    () => parseSubagentToolRequest({ context: "fresh", forkMode: "pruned", tasks: baseTasks }),
    /only valid when context is "fork"/u,
  );
  assert.throws(
    () => parseSubagentToolRequest({ context: "fork", forkMode: "invalid", tasks: baseTasks }),
    /Invalid subagent forkMode/u,
  );

  // Schema exposure is gated strictly on forkModeDeclared.
  const withoutFlag = createSubagentTool(
    { execute: async () => "ok" },
    [],
    false,
    [],
    false,
    false,
    undefined,
    { forkModeDeclared: false },
  );
  const withFlag = createSubagentTool(
    { execute: async () => "ok" },
    [],
    false,
    [],
    false,
    false,
    undefined,
    { forkModeDeclared: true },
  );
  assert.equal(
    new Ajv().compile(withoutFlag.parameters as object)({
      context: "fork",
      forkMode: "pruned",
      tasks: baseTasks,
    }),
    false,
  );
  assert.equal(
    new Ajv().compile(withFlag.parameters as object)({
      context: "fork",
      forkMode: "pruned",
      tasks: baseTasks,
    }),
    true,
  );

  // Emergency rollback: AIDEN_SUBAGENT_FORK_MODE_V2_ENABLED=0 rejects forkMode and reverts supervisor to legacy prose-only fork.
  const previous = process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG];
  process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG] = "0";
  try {
    assert.throws(
      () => parseSubagentToolRequest({ context: "fork", forkMode: "pruned", tasks: baseTasks }),
      /Invalid subagent request/u,
    );
    const legacyParsed = parseSubagentToolRequest({ context: "fork", tasks: baseTasks });
    assert.equal(legacyParsed.context, "fork");
    assert.equal(legacyParsed.forkMode, undefined);

    let capturedChildMessages: unknown[] = [];
    const supervisor = new SubagentSupervisor({
      generationId: "gen-rollback",
      chatId: "chat-pruned-1",
      workspaceId: "ws-1",
      runtime: dummyRuntime(),
      thinkingLevel: "off",
      workspaceRoot: "/workspace",
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      loadPersistedChatForFork: async () => richPersistedChat(),
      runChild: async ({ context }) => {
        capturedChildMessages = context.messages;
        return { role: "scout", label: "Check", status: "completed", summary: "ok" };
      },
    });
    await supervisor.execute({ context: "fork", tasks: baseTasks });
    // Legacy prose-only fork does NOT project [Tool activity] summaries.
    assert.doesNotMatch(JSON.stringify(capturedChildMessages), /\[Tool activity\]/u);
    assert.match(JSON.stringify(capturedChildMessages), /I checked the file and applied the edit/u);
  } finally {
    if (previous === undefined) delete process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG];
    else process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG] = previous;
  }
});

test("pruned fork strips unclosed hidden-envelope tags and cleans up overflow sidecars on pre-launch batch failure", async () => {
  const capture = capturePrunedSubagentContext({
    id: "chat-unclosed-tags",
    updatedAt: 10,
    messages: [
      {
        id: "u1",
        role: "user",
        content: [
          "Visible line one.",
          "<aiden_memory>unclosed memory secret line",
          "<state_update>unclosed state update line",
          "Trailing stray </aiden_memory and </aiden_subagent_fork_frame",
        ].join("\n"),
        createdAt: 1,
      },
    ],
  });
  const text = capture.messages[0]!.content;
  assert.match(text, /Visible line one\./u);
  assert.doesNotMatch(text, /unclosed memory secret/u);
  assert.doesNotMatch(text, /unclosed state update/u);
  assert.doesNotMatch(text, /<\/aiden_memory/iu);
  assert.doesNotMatch(text, /<\/aiden_subagent_fork_frame/iu);

  // Verify partial batch failure after overflow sidecar write leaves zero orphaned overflow dirs.
  const tmpProfile = await mkdtemp(path.join(tmpdir(), "aiden-fork-rollback-"));
  try {
    const projector = new SubagentEventProjector({
      generationId: "gen-rollback-overflow",
      chatId: "chat-rollback-overflow",
      workspaceId: "ws-1",
      modelId: "pruned-model",
      prepareSnapshot: (candidate) => {
        if (candidate.label === "TaskOne") {
          throw new Error("Simulated pre-launch projection failure");
        }
      },
    });
    const supervisor = new SubagentSupervisor({
      generationId: "gen-rollback-overflow",
      chatId: "chat-rollback-overflow",
      workspaceId: "ws-1",
      runtime: dummyRuntime(),
      thinkingLevel: "off",
      workspaceRoot: "/workspace",
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      forkOverflowProfileRoot: tmpProfile,
      projector,
      loadPersistedChatForFork: async () => ({
        id: "chat-rollback-overflow",
        updatedAt: 50,
        messages: [
          { id: "u-big", role: "user", content: "Big " + "w".repeat(70_000), createdAt: 1 },
        ],
      }),
      runChild: async () => ({
        role: "scout",
        label: "TaskOne",
        status: "completed",
        summary: "ok",
      }),
    });

    await assert.rejects(
      supervisor.execute({
        context: "fork",
        forkMode: "pruned",
        tasks: [
          { role: "scout", label: "TaskOne", task: "One" },
          { role: "scout", label: "TaskTwo", task: "Two" },
        ],
      }),
      /Simulated pre-launch projection failure/u,
    );

    const remaining = await readdir(subagentForksRootDir(tmpProfile)).catch(() => []);
    assert.deepEqual(
      remaining,
      [],
      "pre-launch rollback must delete every unprojected run overflow sidecar directory",
    );
  } finally {
    await rm(tmpProfile, { recursive: true, force: true });
  }
});

test("pruned-fork retry writes overflow sidecar for retried runId and cleans up on upsert failure", async () => {
  const tmpProfile = await mkdtemp(path.join(tmpdir(), "aiden-retry-overflow-"));
  try {
    const bigChat = {
      id: "chat-retry-overflow",
      workspaceId: "ws-retry",
      providerId: "pruned-provider",
      model: "pruned-model",
      updatedAt: 500,
      messages: [
        {
          id: "u-big",
          role: "user",
          content:
            "Retry big chat " + "q".repeat(70_000) + " sk-proj-abcdefghijklmnopqrstuvwxyz123456",
          createdAt: 10,
        },
      ],
    };
    const workspace = {
      id: "ws-retry",
      name: "Retry Repo",
      folderPath: tmpProfile,
      permission: "full" as const,
      createdAt: 1,
      updatedAt: 1,
    };
    const sourceSnapshot = {
      version: 2 as const,
      runId: "run-orig-fork",
      groupId: "grp-orig",
      generationId: "gen-orig",
      chatId: "chat-retry-overflow",
      workspaceId: "ws-retry",
      childId: "child-orig",
      depth: 1 as const,
      execution: "foreground" as const,
      context: "fork" as const,
      authorityRevision: 1,
      role: "scout" as const,
      label: "Forked scout",
      taskPreview: "Investigate",
      state: "failed" as const,
      revision: 2,
      startedAt: 10,
      updatedAt: 20,
      finishedAt: 20,
      providerId: "pruned-provider",
      modelId: "pruned-model",
      turns: 1,
      tools: 0,
      tokens: 10,
      warnings: [],
    };

    // Case 1: Successful retry start persists redacted overflow.json under retry runId.
    let childSettled: (() => void) | undefined;
    const childDone = new Promise<void>((resolve) => {
      childSettled = resolve;
    });
    const okAdapter = createSubagentRetryPreparationAdapterV2({
      store: {
        selection: "v2",
        reserveRun: async () => undefined,
        releaseRunReservation: () => undefined,
        upsert: async () => undefined,
      },
      control: { update: (_runId, snapshot) => snapshot },
      getChat: async () => bigChat,
      getWorkspace: async () => workspace,
      validateWorkspace: async () => undefined,
      resolveRuntime: async () => dummyRuntime(),
      runChild: async () => {
        childSettled?.();
        return { role: "scout", label: "Forked scout", status: "completed", summary: "done" };
      },
      forkOverflowProfileRoot: tmpProfile,
      now: () => 1_700_000_000_000,
    });
    const preparedOk = await okAdapter({
      source: sourceSnapshot,
      retryOfRunId: sourceSnapshot.runId,
      runId: "run-retry-ok-1",
      childId: "child-retry-ok-1",
      groupId: "grp-retry-1",
      owner: {
        chatId: "chat-retry-overflow",
        workspaceId: "ws-retry",
        ownerDocumentId: "doc-1",
        authorityRevision: 1,
      },
    });
    preparedOk.start(new AbortController().signal);
    await childDone;
    await preparedOk.registration.settle();

    const sidecarOk = await readPrunedForkOverflowSidecar(tmpProfile, "run-retry-ok-1");
    assert.ok(sidecarOk, "retry must persist pruned-fork overflow sidecar under retry runId");
    assert.equal(sidecarOk.chatId, "chat-retry-overflow");
    assert.doesNotMatch(JSON.stringify(sidecarOk), /sk-proj-/u);

    // Case 2: Failed initial upsert rolls back the written overflow sidecar cleanly.
    const failAdapter = createSubagentRetryPreparationAdapterV2({
      store: {
        selection: "v2",
        reserveRun: async () => undefined,
        releaseRunReservation: () => undefined,
        upsert: async () => {
          throw new Error("Simulated retry upsert failure");
        },
      },
      control: { update: (_runId, snapshot) => snapshot },
      getChat: async () => bigChat,
      getWorkspace: async () => workspace,
      validateWorkspace: async () => undefined,
      resolveRuntime: async () => dummyRuntime(),
      runChild: async () => ({
        role: "scout",
        label: "Forked scout",
        status: "completed",
        summary: "done",
      }),
      forkOverflowProfileRoot: tmpProfile,
      now: () => 1_700_000_000_001,
    });
    const preparedFail = await failAdapter({
      source: sourceSnapshot,
      retryOfRunId: sourceSnapshot.runId,
      runId: "run-retry-fail-1",
      childId: "child-retry-fail-1",
      groupId: "grp-retry-2",
      owner: {
        chatId: "chat-retry-overflow",
        workspaceId: "ws-retry",
        ownerDocumentId: "doc-1",
        authorityRevision: 1,
      },
    });
    preparedFail.start(new AbortController().signal);
    await assert.rejects(preparedFail.registration.settle(), /Simulated retry upsert failure/u);
    assert.equal(
      await readPrunedForkOverflowSidecar(tmpProfile, "run-retry-fail-1"),
      null,
      "failed retry initial upsert must remove its written overflow sidecar",
    );
  } finally {
    await rm(tmpProfile, { recursive: true, force: true });
  }
});

test("60-turn pruned fork with 1,051 spilled entries enforces budget, redacts inline/spilled/cross-field secrets, and stays fast", () => {
  const messages: Record<string, unknown>[] = [];
  let ts = 1_700_000_000_000;
  for (let i = 0; i < 60; i += 1) {
    messages.push({
      id: `u-${i}`,
      role: "user",
      content:
        `User message ${i}: ` +
        (i === 5 ? "token sk-proj-user-turn-secret-0123456789abcdef " : "") +
        "investigation request details ".repeat(67),
      createdAt: ts++,
    });
    const steps = Array.from({ length: 16 }, (_, j) => ({
      id: `tool-${i}-${j}`,
      kind: "tool",
      toolName: j % 2 === 0 ? "read_file" : "grep",
      status: "completed",
      // Cross-field Bearer join test on turn 0 step 0
      target: i === 0 && j === 0 ? "Bearer" : `main/services/module_${i}/file_${j}.ts`,
      detail: i === 0 && j === 0 ? "cross_field_bearer_secret_123456" : `pattern_search_${i}_${j}`,
      lineChanges: j % 5 === 0 ? { additions: 12, deletions: 4 } : undefined,
    }));
    messages.push({
      id: `a-${i}`,
      role: "assistant",
      content:
        `Assistant analysis ${i}: ` +
        (i === 10 ? "api_key=assistant-spilled-secret-9876543210 " : "") +
        "detailed engineering summary ".repeat(72),
      createdAt: ts++,
      timeline: {
        version: 3,
        generationId: `gen-${i}`,
        status: "completed",
        startedAt: ts,
        steps,
      },
    });
  }

  const cpuStart = process.cpuUsage();
  const capture = capturePrunedSubagentContext({
    id: "chat-60-turn-scale",
    updatedAt: ts,
    messages,
  });
  const cpuElapsed = process.cpuUsage(cpuStart);
  const cpuMs = (cpuElapsed.user + cpuElapsed.system) / 1000;

  assert.ok(capture.inlineBytes <= MAX_PRUNED_FORK_BYTES);
  assert.ok(capture.spilledEntries.length >= 1_000);
  const serialized = JSON.stringify(capture);
  assert.doesNotMatch(serialized, /sk-proj-user-turn-secret/u);
  assert.doesNotMatch(serialized, /assistant-spilled-secret/u);
  assert.doesNotMatch(serialized, /cross_field_bearer_secret_123456/u);
  for (const entry of capture.spilledEntries) {
    assert.equal(entry.sha256, createHash("sha256").update(entry.content, "utf8").digest("hex"));
    assert.equal(entry.bytes, Buffer.byteLength(entry.content, "utf8"));
  }
  assert.ok(cpuMs < 2_500, `expected 60-turn pruned fork < 2500ms CPU, took ${cpuMs.toFixed(1)}ms`);
});

test("writePrunedForkOverflowSidecar still redacts external unredacted entries and newly registered runtime secrets", async () => {
  const tmpProfile = await mkdtemp(path.join(tmpdir(), "aiden-fork-sidecar-defense-"));
  const runtimeSecret = "runtime-registered-fork-secret-99887766";
  const group = "test:pruned-fork-sidecar-defense";
  try {
    const capture = capturePrunedSubagentContext({
      id: "chat-runtime-secret",
      updatedAt: 1,
      messages: [
        {
          id: "u1",
          role: "user",
          content: `${"a".repeat(70_000)} ${runtimeSecret}`,
          createdAt: 1,
        },
      ],
    });
    // Register runtime secret AFTER capturePrunedSubagentContext ran.
    registerSecretValues([runtimeSecret], group);

    await writePrunedForkOverflowSidecar({
      profileRoot: tmpProfile,
      chatId: "chat-runtime-secret",
      runId: "run-runtime-secret",
      entries: capture.spilledEntries,
    });
    const loadedTrusted = await readPrunedForkOverflowSidecar(tmpProfile, "run-runtime-secret");
    assert.ok(loadedTrusted);
    assert.doesNotMatch(JSON.stringify(loadedTrusted), new RegExp(runtimeSecret, "u"));

    // Untrusted external caller passing raw unredacted entry directly must still get full redaction.
    const rawContent = "Inspect /Users/alice/private.pem with OPENAI_API_KEY=raw-external-secret";
    await writePrunedForkOverflowSidecar({
      profileRoot: tmpProfile,
      chatId: "chat-runtime-secret",
      runId: "run-external-raw",
      entries: [
        {
          kind: "user_text",
          messageIndex: 0,
          role: "user",
          createdAt: 1,
          sha256: createHash("sha256").update(rawContent, "utf8").digest("hex"),
          bytes: Buffer.byteLength(rawContent, "utf8"),
          content: rawContent,
        },
      ],
    });
    const loadedExternal = await readPrunedForkOverflowSidecar(tmpProfile, "run-external-raw");
    assert.ok(loadedExternal);
    assert.doesNotMatch(JSON.stringify(loadedExternal), /Users|alice|raw-external-secret/u);
  } finally {
    replaceSecretGroup(group, []);
    await rm(tmpProfile, { recursive: true, force: true });
  }
});
