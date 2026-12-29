import assert from "node:assert/strict";
import { describe, test } from "node:test";
import type { AgentMessage, AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import {
  assembleChatPrompt,
  buildWorkspaceChatBasePrompt,
  type ChatPromptAssemblyInput,
} from "./chat-prompt-assembly.js";
import { createMemoryExtension } from "./memory-context.js";
import type { MemoryFact, MemoryScope, MemoryStore } from "./memory-store.js";
import { LOAD_TOOLS_TOOL_NAME } from "./on-demand-tools.js";
import {
  buildCoreCodingSystemPrompt,
  codingToolOptionsForAccess,
} from "./coding-harness-assembly.js";
import { createTodoExtension } from "./rpiv-todo/extension.js";

function tool(name: string, description = `The ${name} tool.`): AgentTool {
  return {
    name,
    label: name,
    description,
    parameters: Type.Object({}),
    execute: async () => ({ content: [{ type: "text", text: "ok" }], details: null }),
  };
}

const basePrompt = "Base host policy.";
const everyday = [tool("read_file"), tool("list_files")];
const withCodemode = [...everyday, tool("codemode"), tool("classify")];

function assemble(input: Partial<ChatPromptAssemblyInput> = {}) {
  return assembleChatPrompt({
    basePrompt,
    tools: everyday,
    resources: {},
    extensions: [],
    allowOnDemandTools: true,
    ...input,
  });
}

const names = (tools: readonly AgentTool[]) => tools.map((entry) => entry.name);

const bot = {
  id: "bot-1",
  revision: "botrev:bot-1",
  name: "Bookkeeper",
  description: "Keeps the receipts in order",
  instructions: "Answer in one line.",
  avatar: { version: 1 as const, shape: "hex" as const, color: "sun" as const },
  createdAt: 1,
  updatedAt: 2,
};
const botWorkspace = {
  botId: bot.id,
  workspaceId: "8604cafe-0648-4b86-bdaa-fc6f27cc4781",
  homePath: "/bots/bot-1",
  createdAt: 4,
  incarnation: { device: "1", inode: "2" },
};

const botChat = {
  definition: bot,
  workspace: botWorkspace,
  fileAuthority: { mode: "full_mac" as const, botHome: true },
};

describe("chat prompt assembly", () => {
  test("an ordinary chat sends its base prompt unchanged and reports no Bot instructions", () => {
    const assembly = assemble();
    assert.equal(assembly.systemPrompt, basePrompt);
    assert.equal(assembly.promptSections["bot-instructions"], "");
  });

  test("a Bot chat adds the runtime contract after the base prompt and reports it as Bot instructions", () => {
    const assembly = assemble({ bot: botChat });
    assert.ok(assembly.systemPrompt.startsWith(basePrompt), "the host policy stays first");
    assert.ok(
      assembly.systemPrompt.includes("Answer in one line."),
      "the persona reaches the prompt",
    );
    assert.ok(
      assembly.systemPrompt.includes(botWorkspace.homePath),
      "the managed home reaches the prompt",
    );
    assert.ok(assembly.promptSections["bot-instructions"].includes("Answer in one line."));
    assert.ok(
      !assembly.promptSections["bot-instructions"].includes(basePrompt),
      "the host policy is not counted as Bot instructions",
    );
  });

  test("the memory extension's facts reach the prompt and are reported as the memory section", async () => {
    const scope: MemoryScope = { kind: "workspace", id: "workspace-1" };
    const fact: MemoryFact = {
      id: "m1",
      scope,
      text: "Uses pnpm.",
      provenance: { kind: "user_edit", sourceId: "m1" },
      createdAt: 1,
      updatedAt: 1,
      confidence: 1,
      reviewState: "approved",
      state: "active",
      alwaysOn: true,
    };
    const store = {
      alwaysOn: async () => [fact],
      recall: async () => [],
    } as unknown as MemoryStore;
    const assembly = assemble({ extensions: [await createMemoryExtension({ store, scope })] });
    assert.ok(assembly.promptSections.memory.includes("Uses pnpm."));
    assert.ok(assembly.systemPrompt.includes("Uses pnpm."));
    assert.equal(assemble().promptSections.memory, "");
  });

  test("with codemode, rarely used tools are held back until the chat loads them, and then stay declared", () => {
    const assembly = assemble({ tools: withCodemode });
    const fresh = names(assembly.toolsFor([]));
    assert.ok(fresh.includes(LOAD_TOOLS_TOOL_NAME));
    assert.ok(!fresh.includes("classify"));
    assert.ok(fresh.includes("read_file"));

    const loaded: AgentMessage[] = [
      {
        role: "assistant",
        content: [
          {
            type: "toolCall",
            id: "call-1",
            name: LOAD_TOOLS_TOOL_NAME,
            arguments: { names: ["classify"] },
          },
        ],
        api: "anthropic-messages",
        provider: "anthropic",
        model: "test",
        usage: {
          input: 0,
          output: 0,
          cacheRead: 0,
          cacheWrite: 0,
          totalTokens: 0,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
        },
        stopReason: "toolUse",
        timestamp: 1,
      },
    ];
    const later = names(assembly.toolsFor(loaded));
    assert.ok(
      later.includes("classify"),
      "a loaded tool is declared from the start of the next run",
    );
    assert.deepEqual(
      later.slice(0, fresh.length),
      fresh,
      "loaded tools are appended, so the earlier list is a prefix",
    );
  });

  test("a chat that may not use on-demand tools declares every admitted tool and no loader", () => {
    const assembly = assemble({ tools: withCodemode, allowOnDemandTools: false });
    const declared = names(assembly.toolsFor([]));
    assert.ok(declared.includes("classify"));
    assert.ok(!declared.includes(LOAD_TOOLS_TOOL_NAME));
    assert.equal(assembly.onDemandTools, undefined);
  });

  test("a Bot chat declares every tool up front even when on-demand tools are allowed", () => {
    const declared = names(
      assemble({ tools: withCodemode, bot: botChat, allowOnDemandTools: true }).toolsFor([]),
    );
    assert.ok(declared.includes("classify"));
    assert.ok(!declared.includes(LOAD_TOOLS_TOOL_NAME));
  });

  test("a Bot's scoped file authority names its approved folders in the prompt", () => {
    const scoped = assemble({
      bot: {
        ...botChat,
        fileAuthority: { mode: "scoped", botHome: false, approvedRoots: ["/Users/me/Receipts"] },
      },
    });
    assert.ok(scoped.systemPrompt.includes("/Users/me/Receipts"));
    assert.ok(!assemble({ bot: botChat }).systemPrompt.includes("/Users/me/Receipts"));
  });

  test("without codemode nothing is held back", () => {
    const declared = names(assemble({ tools: [...everyday, tool("classify")] }).toolsFor([]));
    assert.ok(declared.includes("classify"));
    assert.ok(!declared.includes(LOAD_TOOLS_TOOL_NAME));
  });

  test("with codemode and on-demand tools enabled, deferred extensions with load notes omit eager systemPrompt", () => {
    const todoExtension = createTodoExtension({ tasks: [], nextId: 1 });
    const withOnDemand = assemble({
      tools: [...everyday, tool("codemode")],
      extensions: [todoExtension],
      allowOnDemandTools: true,
    });
    assert.ok(!names(withOnDemand.toolsFor([])).includes("todo"));
    assert.ok(names(withOnDemand.toolsFor([])).includes(LOAD_TOOLS_TOOL_NAME));
    assert.doesNotMatch(
      withOnDemand.systemPrompt,
      /at least three distinct, verifiable checkpoints/u,
      "todo guidance is delivered on load_tools rather than eagerly in Turn-1 systemPrompt",
    );

    const withoutOnDemand = assemble({
      tools: [...everyday, tool("codemode")],
      extensions: [todoExtension],
      allowOnDemandTools: false,
    });
    assert.ok(names(withoutOnDemand.toolsFor([])).includes("todo"));
    assert.match(
      withoutOnDemand.systemPrompt,
      /at least three distinct, verifiable checkpoints/u,
      "non-on-demand chats still receive eager guidance",
    );

    // When load_tools is already present, createOnDemandTools returns undefined so eager guidance must stay.
    const withPreexistingLoader = assemble({
      tools: [...everyday, tool("codemode"), tool(LOAD_TOOLS_TOOL_NAME)],
      extensions: [todoExtension],
      allowOnDemandTools: true,
    });
    assert.equal(withPreexistingLoader.onDemandTools, undefined);
    assert.ok(names(withPreexistingLoader.toolsFor([])).includes("todo"));
    assert.match(
      withPreexistingLoader.systemPrompt,
      /at least three distinct, verifiable checkpoints/u,
      "eager guidance is preserved whenever onDemandTools does not activate",
    );
  });
});

describe("workspace base prompt", () => {
  const base = (permission: "full" | "ask" | "read-only", tools: string[]) =>
    buildWorkspaceChatBasePrompt({
      folderPath: "/workspace/project",
      branch: "main",
      permission,
      tools: tools.map((name) => ({ name })),
    }).then((result) => result.systemPrompt);

  test("a chat that can follow pull requests is told to follow one when it sees work through", async () => {
    for (const permission of ["full", "ask"] as const) {
      assert.match(
        await base(permission, ["read_file", "follow_pull_request"]),
        /see through or merge work .* call follow_pull_request/u,
      );
    }
    assert.doesNotMatch(
      await base("full", ["read_file"]),
      /follow_pull_request/u,
      "not without the tool",
    );
    assert.doesNotMatch(
      await base("read-only", ["read_file", "follow_pull_request"]),
      /follow_pull_request/u,
      "not in a read-only run",
    );
  });

  test("desktop workspace base prompt places global static guidance before workspace folder and branch", async () => {
    const promptA = await buildWorkspaceChatBasePrompt({
      folderPath: "/workspace/alpha",
      branch: "feat-a",
      permission: "full",
      tools: [{ name: "read_file" }],
    }).then((r) => r.systemPrompt);
    const promptB = await buildWorkspaceChatBasePrompt({
      folderPath: "/workspace/beta",
      branch: "feat-b",
      permission: "full",
      tools: [{ name: "read_file" }],
    }).then((r) => r.systemPrompt);
    const folderIndexA = promptA.indexOf("You are working inside the folder:");
    const folderIndexB = promptB.indexOf("You are working inside the folder:");
    assert.ok(folderIndexA > 200, "global static prefix precedes workspace folder");
    assert.equal(folderIndexA, folderIndexB);
    assert.equal(
      promptA.slice(0, folderIndexA),
      promptB.slice(0, folderIndexB),
      "global static prefix is byte-identical across workspaces and branches",
    );
  });
});

describe("shared coding-harness-assembly", () => {
  test("codingToolOptionsForAccess returns lean 4-tool full mode and search-enabled ask/read-only mode", () => {
    assert.deepEqual(codingToolOptionsForAccess("full"), {
      includeSearchTools: false,
      includeRunCommandDescription: false,
    });
    assert.deepEqual(codingToolOptionsForAccess("ask"), {
      includeSearchTools: true,
      includeRunCommandDescription: true,
    });
    assert.deepEqual(codingToolOptionsForAccess("read-only"), {
      includeSearchTools: true,
      includeRunCommandDescription: true,
    });
  });

  test("buildCoreCodingSystemPrompt keeps global static head byte-identical across workspaces and omits <model> unless provided", () => {
    const a = buildCoreCodingSystemPrompt({ includeSearchTools: false, cwd: "/tmp/ws-a" });
    const b = buildCoreCodingSystemPrompt({ includeSearchTools: false, cwd: "/tmp/ws-b" });
    const cwdIdxA = a.indexOf("<cwd>");
    const cwdIdxB = b.indexOf("<cwd>");
    assert.ok(cwdIdxA > 400);
    assert.equal(cwdIdxA, cwdIdxB);
    assert.equal(a.slice(0, cwdIdxA), b.slice(0, cwdIdxB));
    assert.ok(!a.includes("<model>"), "no <model> emitted unless explicitly passed");
    assert.match(a, /Final reply: 1-3 short sentences/u);

    const withModel = buildCoreCodingSystemPrompt({
      includeSearchTools: false,
      modelLine: "DeepSeek V4.1 (deepseek-v4.1-flash)",
      cwd: "/tmp/ws-a",
    });
    assert.equal(withModel.match(/<model>/gu)?.length, 1);
    assert.ok(withModel.indexOf("</rules>") < withModel.indexOf("<model>"));
    assert.ok(withModel.indexOf("</model>") < withModel.indexOf("<cwd>"));
  });
});
