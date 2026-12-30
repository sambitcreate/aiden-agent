// Byte goldens for aiden-chat-orchestration's prompt-prefix-stability parity tests:
// exact system prompts, AGENTS.md nonced sections, mcp_servers sections, frozen-state
// `<state_update>` blocks, Anthropic Messages 4th cache_control breakpoint system blocks,
// and multi-turn wire prefixes. Read-only over main/; writes
// rust/parity/fixtures/agent/orchestration/prefix-stability.json.
//
// Run from the repository root:
//   node --import tsx rust/tools/ts-fixtures/agent/orchestration-prefix.mjs
// `--ts-root <checkout> --ts-commit <sha>` reads another checkout, such as one of `main`. The texts
// come from its main/ alone; the request bodies are made by this repository's Pi packages.

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Type } from "typebox";
import { createInitialSystemMessage, normalizeContext, toToolDeclaration } from "@earendil-works/pi-ai";
import { anthropicMessagesApi } from "@earendil-works/pi-ai/api/anthropic-messages.lazy";
import { openAIResponsesApi } from "@earendil-works/pi-ai/api/openai-responses.lazy";
import { getBuiltinModels } from "@earendil-works/pi-ai/providers/all";
import { tsRootFor } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

const ts = tsRootFor(["typebox", "tsx"]);

const assemblyMod = await import(pathToFileURL(join(ts, "main/services/chat-prompt-assembly.ts")).href);
const sectionsMod = await import(pathToFileURL(join(ts, "main/services/chat-prompt-sections.ts")).href);
const secretMod = await import(pathToFileURL(join(ts, "main/services/prompt-section-secret.ts")).href);
const mcpInstructionsMod = await import(pathToFileURL(join(ts, "main/services/mcp-server-instructions.ts")).href);
const mcpIdentityMod = await import(pathToFileURL(join(ts, "main/services/mcp-tool-identity.ts")).href);
const memoryContextMod = await import(pathToFileURL(join(ts, "main/services/memory-context.ts")).href);
const frozenStateMod = await import(pathToFileURL(join(ts, "main/services/chat-frozen-state.ts")).href);
const cacheBreakpointsMod = await import(pathToFileURL(join(ts, "main/services/prompt-cache-breakpoints.ts")).href);

function textTool(name, description) {
  return {
    name,
    label: name,
    description,
    parameters: Type.Object({ path: Type.Optional(Type.String()) }),
    execute: async () => ({ content: [{ type: "text", text: "ok" }], details: null }),
  };
}

const readFileTool = textTool("read_file", "Read a workspace file.");
const listFilesTool = textTool("list_files", "List workspace files.");
const workspaceTools = [readFileTool, listFilesTool];

// 1. Workspace base prompts
const baseAsk = await assemblyMod.buildWorkspaceChatBasePrompt({
  folderPath: "/workspace/project",
  branch: "main",
  permission: "ask",
  tools: workspaceTools,
});
const baseFull = await assemblyMod.buildWorkspaceChatBasePrompt({
  folderPath: "/workspace/project",
  branch: "feature/login",
  permission: "full",
  tools: workspaceTools,
});

// 2. Assembled workspace prompt with memory + 4th Anthropic cache breakpoint
const memoryScope = { kind: "workspace", id: "workspace-1" };
const fact = (id, text) => ({
  id,
  scope: memoryScope,
  text,
  provenance: { kind: "user_edit", sourceId: id },
  createdAt: 1,
  updatedAt: 1,
  confidence: 1,
  reviewState: "approved",
  state: "active",
  alwaysOn: true,
});
const memoryExt1 = await memoryContextMod.createMemoryExtension({
  store: { alwaysOn: async () => [fact("m1", "Prefers short answers.")], list: async () => [fact("m1", "Prefers short answers.")], recall: async () => [] },
  scope: memoryScope,
});
const assembledWithMemory = assemblyMod.assembleChatPrompt({
  basePrompt: baseAsk.systemPrompt,
  tools: workspaceTools,
  resources: {},
  extensions: [memoryExt1],
  allowOnDemandTools: true,
});

const chatId = "stable-head-wiring";
cacheBreakpointsMod.rememberStableHead(chatId, assembledWithMemory.stableHead);
const nativeAnthropic = getBuiltinModels("anthropic")[0];
let stableHeadRequestBody;
const breakpointed = cacheBreakpointsMod.withPromptCacheBreakpoints(anthropicMessagesApi().streamSimple);
await breakpointed(
  nativeAnthropic,
  normalizeContext({
    systemPrompt: assembledWithMemory.systemPrompt,
    tools: assembledWithMemory.toolsFor([]),
    messages: [{ role: "user", content: "Synthetic wiring check", timestamp: 1 }],
  }),
  {
    apiKey: "offline-fixture",
    sessionId: chatId,
    onPayload: (payload) => {
      stableHeadRequestBody = structuredClone(payload);
      throw new Error("captured");
    },
    fetch: async () => {
      throw new Error("no network");
    },
  },
).result().catch(() => {});

// 3. Deterministic AGENTS.md section bytes (with fixed device key)
const root = mkdtempSync(join(tmpdir(), "aiden-prefix-fixture-"));
let agentsSection;
let agentsSectionEdited;
let agentsNonce;
try {
  const globalRoot = join(root, "global");
  const workspaceRoot = join(root, "workspace");
  const userDataDir = join(root, "user-data");
  mkdirSync(globalRoot);
  mkdirSync(workspaceRoot);
  mkdirSync(userDataDir);
  const fixedHexKey = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  writeFileSync(join(userDataDir, secretMod.PROMPT_SECTION_KEY_FILE), `${fixedHexKey}\n`, { mode: 0o600 });
  writeFileSync(join(workspaceRoot, "AGENTS.md"), "Use tabs for indentation.\n");
  secretMod.forgetPromptSectionDeviceKeys();
  const refresher1 = await sectionsMod.createChatAgentsInstructions({
    userDataDir,
    chatId: "prompt-prefix-harness",
    globalRoot,
    workspaceRoot,
    revalidate: async () => {},
  });
  const ctx1 = await refresher1.apply({ messages: [] });
  const sec1 = ctx1.messages[0].sections;
  const key1 = Object.keys(sec1)[0];
  agentsNonce = key1.replace("agents-instructions-", "");
  agentsSection = sec1[key1];

  writeFileSync(join(workspaceRoot, "AGENTS.md"), "Use spaces for indentation.\n");
  const ctx2 = await refresher1.apply(ctx1);
  agentsSectionEdited = ctx2.messages[1].sections[key1];
} finally {
  rmSync(root, { recursive: true, force: true });
}

// 4. MCP section bytes
const linearMcpTool = mcpIdentityMod.markMcpAgentTool(
  Object.assign(textTool("linear_search", "Search Linear."), {
    codemode: true,
    discovery: Object.freeze({
      namespace: "mcp:linear000000000000000000",
      label: "Linear",
      alias: "linear",
      description: "Issue tracker tools.",
    }),
  }),
  { serverId: "linear", toolName: "search" },
);
const mcpSectionText = mcpInstructionsMod.renderMcpServersSection([linearMcpTool], {
  declared: new Set(["read_file", "list_files", "codemode"]),
  connecting: false,
});

// 5. Frozen-state `<state_update>` outputs
const memBlock1 = memoryContextMod.formatAlwaysOnMemory(memoryScope, [fact("m1", "Prefers short answers.")]);
const memBlock12 = memoryContextMod.formatAlwaysOnMemory(memoryScope, [
  fact("m1", "Prefers short answers."),
  fact("m2", "Uses pnpm."),
]);
const memBlock13 = memoryContextMod.formatAlwaysOnMemory(memoryScope, [
  fact("m1", "Prefers short answers."),
  fact("m3", "Deploys on Fridays."),
]);
const stateBaseAsk = { branch: "main", permission: "ask", memory: "", canvas: "" };
const stateBranchSwitch = { branch: "feature/login", permission: "ask", memory: "", canvas: "" };
const statePermFull = { branch: "main", permission: "full", memory: "", canvas: "" };
const stateMem1 = { branch: "main", permission: "ask", memory: memBlock1, canvas: "" };
const stateMem12 = { branch: "main", permission: "ask", memory: memBlock12, canvas: "" };
const stateMem13 = { branch: "main", permission: "ask", memory: memBlock13, canvas: "" };

const updateBranchSwitch = frozenStateMod.chatStateUpdateText(
  frozenStateMod.chatStateRecord(stateBaseAsk),
  stateBranchSwitch,
);
const updatePermFull = frozenStateMod.chatStateUpdateText(
  frozenStateMod.chatStateRecord(stateBaseAsk),
  statePermFull,
);
const updatePermAsk = frozenStateMod.chatStateUpdateText(
  frozenStateMod.chatStateRecord(statePermFull),
  stateBaseAsk,
);
const updateMemAdded = frozenStateMod.chatStateUpdateText(
  frozenStateMod.chatStateRecord(stateMem1),
  stateMem12,
);
const updateMemRemoved = frozenStateMod.chatStateUpdateText(
  frozenStateMod.chatStateRecord(stateMem13),
  stateMem1,
);

const sevenFacts = Array.from({ length: 7 }, (_, i) => fact(`m${7 - i}`, `Fact number ${7 - i}.`));
const memSix = memoryContextMod.formatAlwaysOnMemory(memoryScope, sevenFacts.slice(1)); // m6..m1
const memTopSix = memoryContextMod.formatAlwaysOnMemory(memoryScope, sevenFacts.slice(0, 6)); // m7..m2
const updateMemUnpinned = frozenStateMod.chatStateUpdateText(
  frozenStateMod.chatStateRecord({ branch: "main", permission: "ask", memory: memSix, canvas: "" }),
  {
    branch: "main",
    permission: "ask",
    memory: memTopSix,
    approved: sevenFacts.map(memoryContextMod.formatMemoryFactLine),
    canvas: "",
  },
);
const updateMemUnreadable = frozenStateMod.chatStateUpdateText(
  frozenStateMod.chatStateRecord({ branch: "main", permission: "ask", memory: memSix, canvas: "" }),
  {
    branch: "main",
    permission: "ask",
    memory: memTopSix,
    approved: [],
    canvas: "",
  },
);

// 6. Wire prefix rendering (Anthropic Messages & OpenAI Responses) for a clean 2-turn chat
async function renderWire(wireApi, midConversationSystem, messages, systemPrompt, tools) {
  const streams = wireApi === "openai-responses" ? openAIResponsesApi() : anthropicMessagesApi();
  const model = {
    ...nativeAnthropic,
    api: wireApi,
    provider: "prompt-prefix-harness",
    id: "faux-model",
    name: "Faux",
    baseUrl: wireApi === "openai-responses" ? "https://offline.invalid/v1" : "https://offline.invalid",
    compat: wireApi === "openai-responses"
      ? { supportsMidConvoSystemMessages: midConversationSystem, supportsAdditionalTools: midConversationSystem }
      : { supportsMidConvoSystemMessages: midConversationSystem, supportsMidConvoToolChanges: midConversationSystem },
  };
  let captured;
  await streams.streamSimple(
    model,
    { systemPrompt, tools, messages },
    {
      apiKey: "offline-noncredential",
      cacheRetention: "short",
      maxRetries: 0,
      onPayload: (payload) => {
        captured = structuredClone(payload);
        throw new Error("captured");
      },
      fetch: async () => {
        throw new Error("no network");
      },
    },
  ).result().catch(() => {});
  return captured;
}

const wireAssembled = assemblyMod.assembleChatPrompt({
  basePrompt: baseAsk.systemPrompt,
  tools: workspaceTools,
  resources: {},
  extensions: [],
  allowOnDemandTools: true,
});
const wireTools = wireAssembled.toolsFor([]).map(toToolDeclaration);
const turn1Messages = [
  createInitialSystemMessage(wireAssembled.systemPrompt, wireTools),
  { role: "user", content: "Summarize the project.", timestamp: 1000 },
];
const turn2Messages = [
  ...turn1Messages,
  {
    role: "assistant",
    content: [{ type: "text", text: "It is a small project." }],
    api: "anthropic-messages",
    provider: "prompt-prefix-harness",
    model: "faux-model",
    usage: { input: 10, output: 5, cacheRead: 0, cacheWrite: 0, totalTokens: 15, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } },
    stopReason: "stop",
    timestamp: 1001,
  },
  { role: "user", content: "Now list the files.", timestamp: 1002 },
];

const anthropicTurn1 = await renderWire("anthropic-messages", false, turn1Messages, wireAssembled.systemPrompt, wireTools);
const anthropicTurn2 = await renderWire("anthropic-messages", false, turn2Messages, wireAssembled.systemPrompt, wireTools);
const responsesTurn1 = await renderWire("openai-responses", true, turn1Messages, wireAssembled.systemPrompt, wireTools);
const responsesTurn2 = await renderWire("openai-responses", true, turn2Messages, wireAssembled.systemPrompt, wireTools);

const outPath = writeFixture("agent/orchestration", "prefix-stability.json", fileURLToPath(import.meta.url), {
  workspaceBasePrompt: {
    askMain: baseAsk.systemPrompt,
    fullFeature: baseFull.systemPrompt,
  },
  assembledWithMemory: {
    systemPrompt: assembledWithMemory.systemPrompt,
    stableHead: assembledWithMemory.stableHead,
    memorySection: assembledWithMemory.promptSections.memory,
    anthropicSystemBlocks: stableHeadRequestBody.system,
  },
  agentsSection: {
    fixedHexKey: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    chatId: "prompt-prefix-harness",
    nonce: agentsNonce,
    initial: agentsSection,
    edited: agentsSectionEdited,
  },
  mcpSectionText,
  stateUpdates: {
    branchSwitch: updateBranchSwitch,
    permFull: updatePermFull,
    permAsk: updatePermAsk,
    memAdded: updateMemAdded,
    memRemoved: updateMemRemoved,
    memUnpinned: updateMemUnpinned,
    memUnreadable: updateMemUnreadable,
  },
  wirePrefixes: {
    anthropicTurn1: { tools: anthropicTurn1.tools, system: anthropicTurn1.system },
    anthropicTurn2: { tools: anthropicTurn2.tools, system: anthropicTurn2.system },
    responsesTurn1: { input: responsesTurn1.input },
    responsesTurn2: { input: responsesTurn2.input },
  },
});

console.log(`wrote ${outPath}`);
