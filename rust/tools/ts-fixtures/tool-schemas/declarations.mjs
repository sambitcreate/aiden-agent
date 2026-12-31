// Declaration golden for the tools the model is offered: name, label, description and parameters
// exactly as JSON.stringify writes them, one entry per variant main can publish.
//
// Most factories only need their ports at call time, so they are built over a stub that answers
// anything (`full`) and one that answers nothing (`minimal`); when both give the same declaration
// the golden keeps one variant, `default`. Tools whose declaration follows named switches are built
// for each of them. Nothing is executed: no network, no files outside a new temp folder.
//
// Run `workspace-tools.mjs` with the same arguments after it: that one writes the variants of the
// reading and writing tools into the file this one makes anew. This one also writes the image and
// classifier tools of three hosts to `crates/aiden-extensions/tests/fixtures/`.
//
// `--ts-root <checkout> --ts-commit <sha>` reads another checkout, such as one of `main`.

import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { repoRoot, tsRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

const script = fileURLToPath(import.meta.url);
const ts = tsRoot();
const load = (path) => import(join(ts, "main/services", path));

/** Answers every property, call and construction with itself: "all ports are there". */
const everything = new Proxy(function () {}, {
  get: (_target, key) => {
    if (key === Symbol.toPrimitive) return () => "stub";
    if (key === Symbol.iterator) return function* () {};
    if (key === "then") return undefined;
    if (key === "length") return 0;
    return everything;
  },
  apply: () => everything,
  construct: () => everything,
  has: () => true,
});
/** Has no property at all: "no optional port is there". */
const nothing = new Proxy({}, { get: (_target, key) => (key === Symbol.toPrimitive ? () => "stub" : undefined) });

/** Every tool a factory result carries: a tool, a list, `{ tool }`, `{ tools }` or an extension. */
async function toolsOf(value) {
  if (typeof value === "function") {
    const registered = [];
    await value({ registerTool: (tool) => registered.push(tool), registerCommand() {}, on() {}, events: everything });
    return registered;
  }
  if (Array.isArray(value)) return value;
  if (Array.isArray(value?.tools)) return value.tools;
  return [value?.tool ?? value];
}

const declared = {};
/** Adds the tools of one build. The JSON round trip drops TypeBox's symbol keys, as a request does. */
async function add(variant, value, only) {
  for (const tool of await toolsOf(await value)) {
    if (!tool?.name || !tool.parameters) throw new Error(`${variant}: not a tool`);
    if (only && !only.includes(tool.name)) continue;
    const { name, label, description, parameters } = tool;
    const variants = (declared[name] ??= {});
    const entry = JSON.parse(JSON.stringify({ label, description, parameters }));
    if (variants[variant] && JSON.stringify(variants[variant]) !== JSON.stringify(entry)) {
      throw new Error(`${name}: variant ${variant} has two declarations`);
    }
    variants[variant] = entry;
  }
}

/** Factories over ports only. */
const PORT_FACTORIES = [
  ["aiden-app-tools.ts", "createAidenAppTools"],
  ["aiden-utility-tools.ts", "createAidenUsageTool"],
  ["aiden-utility-tools.ts", "createAidenWindowTool"],
  ["aiden-utility-tools.ts", "createCreateImagesStudioTool"],
  ["aiden-ui-tool.ts", "createRenderUiTool"],
  ["ask-user-question-extension.ts", "createAskUserQuestionExtension"],
  ["assistant/mcp-tool.ts", "createAssistantMcpServerTool"],
  ["assistant/project-tool.ts", "createAssistantProjectTool"],
  ["automation-propose-tool.ts", "createAidenProposeAutomationTool"],
  ["bot-bridge-tool.ts", "createAidenBotsTool"],
  ["bot-commitments/tool.ts", "createNoteFollowUpTool"],
  ["bot-lessons/how-to-tool.ts", "createNoteHowToTool"],
  ["bot-memory/recall.ts", "createBotRecallTool"],
  ["bot-messages/tool.ts", "createMessageBotTool"],
  ["bot-routine-notes.ts", "createRoutineNotesTool"],
  ["bot-routines-tool.ts", "createBotRoutinesTool"],
  ["bot-runtime-tools/suggest-connection.ts", "createSuggestConnectionTool"],
  ["bot-runtime/bot-rules-tool.ts", "createBotListRulesTool"],
  ["bot-skills/propose-tool.ts", "createProposeSkillTool"],
  ["bot-wake-ups/wake-up-tool.ts", "createWakeUpTool"],
  ["bot-workspace-chats/tool.ts", "createBotWorkspaceChatsTool"],
  ["chat-manage-tool.ts", "createAidenManageChatsTool"],
  ["chat-orchestration/child-chats-tool.ts", "createChildChatsTool"],
  ["computer-use/tool.ts", "createComputerUseAgentTool"],
  ["design-canvas/app-server/app-tool.ts", "createDesignAppTool"],
  ["design-canvas/design-md/tool.ts", "createDesignSystemTool"],
  ["design-canvas/design-mode-tool.ts", "createDesignModeTool"],
  ["follow-through/background-job-tool.ts", "createBackgroundJobTool"],
  ["follow-through/check-back-tool.ts", "createCheckBackTool"],
  ["follow-through/pull-request-follow-tool.ts", "createPullRequestFollowTool"],
  ["form-fill/tool.ts", "createFormFillAgentTool"],
  ["generative-ui-extension.ts", "createVisualizeGuideTool"],
  ["git-manage-tool.ts", "createAidenGitTool"],
  ["github/pull-request-tool.ts", "createPullRequestTool"],
  ["goal/propose-goal-tool.ts", "createProposeGoalTool"],
  ["mcp-manage-tool.ts", "createAidenManageMcpTool"],
  ["mcp-push-events.ts", "createListMcpEventsTool"],
  ["pi-codemode.ts", "createPiCodemodeTool"],
  ["pi-model-tools.ts", "createPiModelTools"],
  ["preview-visual-tool.ts", "createPreviewVisualTool"],
  ["provider-manage-tool.ts", "createAidenManageProvidersTool"],
  ["schedule-tool.ts", "createAssistantScheduleListTool"],
  ["share-image-tool.ts", "createShareImageTool"],
  ["skill-propose-tool.ts", "createAidenProposeSkillTool"],
  ["skill-tools.ts", "makeSkillTool"],
  ["subagents/agent-memory-tool.ts", "createSubagentMemoryTool"],
  ["subagents/subagent-escalation-v2.ts", "createContactSupervisorTool"],
  ["system-proposals-tool.ts", "createAidenSystemProposalsTool"],
  ["terminal-panel-tool.ts", "createTerminalPanelTool"],
  ["voice-control-tool.ts", "createAidenVoiceTool"],
  ["workspace-artifacts/tool.ts", "createWorkspaceArtifactTool"],
  ["workspace-manage-tool.ts", "createAidenManageWorkspacesTool"],
];
/** The factories that need a port to build at all, so there is no minimal form. */
const FULL_ONLY = [
  ["bot-computers/computer-shell-tool.ts", "createBotComputerShellTool"],
  ["bot-computers/computer-tool.ts", "createBotComputerTool"],
  ["vision-analysis-tool-core.ts", "createVisionAnalysisTool"],
];
const stubs = (stub) => Array.from({ length: 6 }, () => stub);
for (const [file, factory] of [...PORT_FACTORIES, ...FULL_ONLY]) {
  const make = (await load(file))[factory];
  if (!make) throw new Error(`${file} no longer exports ${factory}`);
  await add("full", make(...stubs(everything)));
}
for (const [file, factory] of PORT_FACTORIES) {
  await add("minimal", (await load(file))[factory](...stubs(nothing)));
}

// Tools whose declaration follows named switches.
const { createMemoryExtension } = await load("memory-context.ts");
await add("full", createMemoryExtension(everything));
const { createBotMemoryTool } = await load("bot-memory/tool.ts");
await add("person", createBotMemoryTool("bot", everything, {}));
await add("add-only", createBotMemoryTool("bot", everything, { addOnly: true }));
const { createSubmitResultTool } = await load("chat-orchestration/submit-result-tool.ts");
await add("child-chat", createSubmitResultTool(everything));
const { createGenerativeUiExtension } = await load("generative-ui-extension.ts");
await add("generative-ui", createGenerativeUiExtension(nothing), ["render_artifact"]);
const { createHooksTool } = await load("hooks-tool.ts");
await add("workspace", createHooksTool({ chatId: "chat-1", workspaceRoot: "/workspace", service: () => undefined }));
await add("chat", createHooksTool({ chatId: "chat-1", service: () => undefined }));
const { createTodoExtension } = await load("rpiv-todo/extension.ts");
await add("chat", createTodoExtension({ tasks: [], nextId: 1 }));
const { createDurableToolOutputs } = await load("tool-output-context.ts");
await add("chat", createDurableToolOutputs({ ...everything, tools: [] }));
const { createPiToolDiscovery } = await load("pi-tool-discovery.ts");
await add("chat", createPiToolDiscovery({ tools: () => [] }).toolSearch);
const { createBrowserAgentTools } = await load("browser-tools.ts");
const browser = { workspaceId: "workspace-1", chatId: "chat-1", generationId: "generation-1" };
await add("workspace", createBrowserAgentTools(browser));
await add("bot", createBrowserAgentTools({ ...browser, profile: "bot" }));
const { createDeviceAgentTools } = await load("devices/device-tools.ts");
await add("chat", createDeviceAgentTools({ chatId: "chat-1", port: everything }));
const schedule = await load("schedule-tool.ts");
await add("workspace", schedule.createScheduleTaskTool("workspace-1"));
const modelSelection = {
  providerId: "openai",
  providerName: "OpenAI",
  model: "model",
  modelName: "Model",
  providerFingerprint: "0".repeat(64),
};
await add("assistant", schedule.createScheduleTaskTool({ kind: "assistant-attended", modelSelection }));
await add("assistant", schedule.createAssistantEditAutomationTool(modelSelection));
await add("bot-routine", schedule.createBotRoutinesTool(...stubs(everything)));

// Live app frames add fields and words to the canvas tools.
const { createDesignCanvasTools } = await load("design-canvas/canvas-tools.ts");
const [canvas] = stubs(everything);
const canvasDeps = { chatId: "chat-1", workspaceRoot: "/workspace", store: canvas, broadcast: canvas, seesImages: true };
await add("live", createDesignCanvasTools({ ...canvasDeps, designLive: true, apps: canvas, boards: canvas, inspectApp: canvas }));
await add("limited", createDesignCanvasTools(canvasDeps));

// Tools only a Bot has.
const [port] = stubs(everything);
const { routineNoUpdateCandidate } = await load("bot-routine-no-update.ts");
await add("bot", routineNoUpdateCandidate("bot", port));
const { signInCandidate } = await load("bot-runtime/bot-sign-in-tool.ts");
const { botHandoffCandidate } = await load("bot-runtime/bot-handoff-tool.ts");
const places = {
  "no-place": { browser: false, computer: false },
  browser: { browser: true, computer: false },
  computer: { browser: false, computer: true },
  "browser-computer": { browser: true, computer: true },
};
for (const [variant, targets] of Object.entries(places)) {
  await add(variant, botHandoffCandidate("bot", port, { targets }));
  if (variant !== "no-place") await add(variant, signInCandidate("bot", port, { targets }));
}
const { proposePlanCandidate, planStepCandidate } = await load("bot-runtime/bot-plan-tools.ts");
await add("bot", proposePlanCandidate("bot", port));
await add("bot", planStepCandidate("bot", port));
const { updateBotCandidate } = await load("bot-settings-changes/tool.ts");
await add("bot", updateBotCandidate("bot", port));
const { botOpenWorkCandidate } = await load("bot-open-work/tool.ts");
await add("bot", botOpenWorkCandidate("bot", port));
const { botPeerCandidate } = await load("bot-peers/tool.ts");
await add("bot", botPeerCandidate("bot", port));
const { createBotComputerTool } = await load("bot-computers/computer-tool.ts");
await add("elements", createBotComputerTool("bot", port, { elementControl: true }));
const { botAwaitEventCandidate } = await load("bot-waits/tool.ts");
await add("bot", botAwaitEventCandidate("bot", port));
const { botQuestionCandidate } = await load("bot-runtime/bot-question-tool.ts");
await add("bot", botQuestionCandidate("bot", port));
const { createBotBrowser } = await load("bot-runtime/bot-browser-tools.ts");
const botTurn = { ...browser, botName: "Bot", supportsImages: true };
const botBrowser = await createBotBrowser(port).candidates("bot", botTurn);
await add("bot", botBrowser.map((candidate) => candidate.tool));

// The tool that loads the others, over one example: its description ends with their list.
const { createOnDemandTools } = await load("on-demand-tools.ts");
const example = { name: "example", label: "Example", description: "An example.", parameters: {} };
await add("example", createOnDemandTools([example], new Set(["example"])).initialTools([]));

const { createVccRecallTool } = await load("pi-vcc/recall.ts");
await add("chat", createVccRecallTool(everything));
const { createBrowserDiscovery } = await load("browser-discovery.ts");
await add("chat", createBrowserDiscovery([], everything));
const { AdvisorRuntime } = await load("advisor-runtime.ts");
const reviewer = { providerId: "openai", providerLabel: "OpenAI", modelId: "model", modelLabel: "Model", efforts: [] };
const advisor = new AdvisorRuntime({ attempts: { initialize: async () => {} }, listCandidates: async () => [reviewer] });
await add(
  "chat",
  advisor.extensionForGeneration({
    scope: { usageSource: "chat", bot: false, child: false, rendererOwner: true, excluded: false },
    executor: { providerId: "openai", modelId: "model" },
    executorTools: [],
    getLiveMessages: () => [],
  }),
);

// Helpers.
const { createSubagentTool } = await load("subagents/subagent-tool.ts");
const subagent = (write, shell, delegation, declaration) =>
  createSubagentTool(everything, [], write, [], shell, delegation, undefined, declaration);
const listHelpers = async () => [];
await add("read-only", subagent(false, false, false, {}));
await add("background", subagent(true, true, true, { listHelpers, backgroundDeclared: true, modelChoiceDeclared: true, mcpMutationsDeclared: true }));
await add("pipelines", subagent(true, false, false, { pipelinesDeclared: true }));
await add("background-pipelines", subagent(true, true, false, { backgroundDeclared: true, pipelinesDeclared: true }));
await add("pipelines-scripts", subagent(true, true, false, { listHelpers, pipelinesDeclared: true, workflowScriptsDeclared: true }));
const everySwitch = {
  listHelpers,
  mcpMutationsDeclared: true,
  modelChoiceDeclared: true,
  worktreeDeclared: true,
  backgroundDeclared: true,
  structuredOutputDeclared: true,
  acceptanceGatesDeclared: true,
  customAgentsDeclared: true,
  forkModeDeclared: true,
  pipelinesDeclared: true,
  workflowScriptsDeclared: true,
  workflowResumeDeclared: true,
};
await add("everything", subagent(true, true, true, everySwitch));
// AIDEN_SUBAGENT_FORK_MODE_V2_ENABLED=0, and the worktree switch off as well.
const noForkMode = { ...everySwitch, forkModeDeclared: false };
await add("no-fork-mode", subagent(true, true, true, noForkMode));
await add("no-fork-mode-or-worktree", subagent(true, true, true, { ...noForkMode, worktreeDeclared: false }));
const { createSubagentSubmitResultTool } = await load("subagents/subagent-structured-output.ts");
await add("helper", createSubagentSubmitResultTool(...stubs(nothing)));
const { createSubagentShellTool } = await load("subagents/subagent-shell.ts");
const { createSubagentWorkspaceWriteTools } = await load("subagents/subagent-workspace-write.ts");
for (const [variant, implementer] of [["helper", false], ["implementer", true]]) {
  await add(variant, createSubagentShellTool(implementer));
  await add(variant, createSubagentWorkspaceWriteTools(implementer));
}
const { SubagentWebProxyHost } = await load("subagents/subagent-web-proxy.ts");
// The proxy only hands its tool to an exact foreground grant with web access.
const webGrant = {
  version: 2,
  ...{ grantId: "grant", treeRootId: "tree", runId: "run", depth: 1, authorityRevision: 1 },
  ...{ generationId: "generation", chatId: "chat", workspaceId: "workspace", workspaceRevision: "revision" },
  ...{ ownerDocumentId: "document", providerFingerprint: "provider", modelFingerprint: "model" },
  ...{ contextRevision: "context", execution: "foreground", context: "fresh", thinkingLevel: "off" },
  capabilities: { workspaceRead: false, workspaceWrite: false, shell: false, web: true, mcp: [], delegation: false },
  budgets: {
    ...{ deadlineMs: 60_000, maxTurns: 4, maxToolCalls: 4, maxOutputChars: 4_000, maxTokens: 4_000, maxLaunches: 1 },
    ...{ maxDepth: 1, maxActive: 1, maxQueued: 1, maxNetworkOperations: 1 },
  },
  expiresAt: 2,
};
await add("helper", new SubagentWebProxyHost({ now: () => 1 }).toolForAuthority(webGrant, everything, everything));

// File tools, over a new empty folder: the declarations name no path of it.
const home = realpathSync(mkdtempSync(join(tmpdir(), "aiden-tool-declarations-")));
let botFiles;
try {
  const { buildCodingTools } = await load("coding-tools.ts");
  await add("workspace", buildCodingTools(home));
  const { createDisplayImageExtensionRuntime } = await load("display-image-extension.ts");
  await add("chat", createDisplayImageExtensionRuntime({ workspaceRoot: home, onArtifact: everything }).extension);
  const { buildBotFileTools } = await load("bot-file-tool-router.ts");
  const place = (id, label) => {
    const root = join(home, id);
    mkdirSync(root);
    return { id, label, root };
  };
  const defaultLocation = place("home", "Bot folder");
  const list = (options) =>
    buildBotFileTools({ defaultLocation, ...options }).map(({ name, label, description, parameters }) =>
      JSON.parse(JSON.stringify({ name, label, description, parameters })),
    );
  botFiles = {
    single: list({}),
    many: list({
      additionalLocations: [place("docs", "Documents")],
      lateLocation: { id: "run.access", label: "Allowed for this task", resolve: async () => undefined },
    }),
  };
} finally {
  rmSync(home, { recursive: true, force: true });
}

/** One declaration for both stubs is one variant, and so is one for all variants. */
for (const [name, variants] of Object.entries(declared)) {
  const { full, minimal, ...others } = variants;
  if (full && minimal && JSON.stringify(full) === JSON.stringify(minimal)) {
    declared[name] = { default: full, ...others };
  }
}
for (const variants of Object.values(declared)) {
  const distinct = new Set(Object.values(variants).map((entry) => JSON.stringify(entry)));
  if (distinct.size === 1 && Object.keys(variants).length > 0) {
    const [entry] = Object.values(variants);
    for (const key of Object.keys(variants)) delete variants[key];
    variants.default = entry;
  }
}
const tools = Object.fromEntries(Object.entries(declared).sort(([left], [right]) => (left < right ? -1 : 1)));
console.log(writeFixture("tool-schemas", "declarations.json", script, { tools }));
console.log(writeFixture("tool-schemas", "bot-file-tools.json", script, botFiles));

// Only which ports a host has changes these declarations; none of them is called.
const { createPiModelTools } = await load("pi-model-tools.ts");
const unused = () => undefined;
const min = { imageModels: {} };
const save = { ...min, saveImage: unused };
const full = {
  ...save,
  classifierModels: {},
  placeImages: unused,
  listImages: unused,
  resolveImage: unused,
  resolveImages: unused,
};
const hosts = Object.entries({ min, full, save }).map(([host, ports]) => [
  host,
  createPiModelTools(ports).map(({ name, label, description, codemode, replay, parameters }) => ({
    name,
    label,
    description,
    codemode,
    replay,
    parameters,
  })),
]);
const modelTools = "rust/crates/aiden-extensions/tests/fixtures/model_tools_declarations.json";
writeFileSync(join(repoRoot, modelTools), `${JSON.stringify(Object.fromEntries(hosts), null, 1)}\n`);
console.log(modelTools);
process.exit(0);
