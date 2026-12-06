import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import Ajv from "ajv";
import { createSubagentTool } from "./subagent-tool.js";
import { effectiveSubagentTaskCapabilities, parseSubagentToolRequest } from "./contracts.js";
import type { SubagentSupervisor } from "./subagent-supervisor.js";
import { subagentWorkspaceWriteAllowedForGeneration } from "./eligibility.js";

function tool(
  writeEnabled = false,
  mutationsEnabled = false,
  shellEnabled = false,
  delegationEnabled = false,
) {
  return createSubagentTool(
    {
      execute: async () => "done",
    } as unknown as SubagentSupervisor,
    [
      { serverId: "docs", tools: ["lookup", "search"] },
      { serverId: "calendar", tools: ["list_events"] },
    ],
    writeEnabled,
    mutationsEnabled ? [{ serverId: "docs", tools: ["publish"] }] : [],
    shellEnabled,
    delegationEnabled,
  );
}

function request(serverId: string, toolName: string) {
  return {
    capabilities: {
      workspaceRead: false,
      web: false,
      mcp: [{ serverId, tools: [toolName] }],
    },
    tasks: [{ role: "scout", label: "Inspect", task: "Inspect one source" }],
  };
}

test("the declaration is the same for every inventory; action list returns the live one", async () => {
  // The servers, tools and models change as the person connects things; the
  // declaration must not, so the cached tool list survives. Unknown pairs are
  // refused by the host before launch (request-capabilities-v2 tests).
  const other = createSubagentTool(
    { execute: async () => "done" } as unknown as SubagentSupervisor,
    [{ serverId: "tickets", tools: ["find"] }],
    false,
    [],
    false,
    false,
  );
  const empty = createSubagentTool({
    execute: async () => "done",
  } as unknown as SubagentSupervisor);
  for (const declared of [other, empty]) {
    assert.equal(declared.description, tool().description);
    assert.deepEqual(declared.parameters, tool().parameters);
  }
  const validate = new Ajv().compile(tool().parameters as object);
  assert.equal(validate(request("docs", "lookup")), true);
  assert.equal(validate({ action: "list" }), true);

  const listed = await tool(false, true).execute("call-1", { action: "list" });
  const text = listed.content[0]?.type === "text" ? listed.content[0].text : "";
  const inventory = JSON.parse(text);
  assert.deepEqual(inventory.mcp, [
    { serverId: "docs", tools: ["lookup", "search"] },
    { serverId: "calendar", tools: ["list_events"] },
  ]);
  assert.deepEqual(inventory.mcpMutations, [{ serverId: "docs", tools: ["publish"] }]);
  assert.deepEqual(inventory.models, []);
});

test("action list launches nothing; any other call reaches the supervisor", async () => {
  const calls: unknown[] = [];
  const delegated = createSubagentTool(
    {
      execute: async (params: unknown) => {
        calls.push(params);
        return "ran";
      },
    } as unknown as SubagentSupervisor,
    [{ serverId: "docs", tools: ["lookup"] }],
  );
  await delegated.execute("call-1", { action: "list" });
  assert.deepEqual(calls, []);
  const ran = await delegated.execute("call-2", { action: "run", ...request("docs", "lookup") });
  assert.equal(ran.content[0]?.type === "text" ? ran.content[0].text : "", "ran");
  assert.equal(calls.length, 1);
  // The host parser accepts the declared default and nothing else.
  const tasks = request("docs", "lookup").tasks;
  assert.equal(parseSubagentToolRequest({ action: "run", tasks }).tasks.length, 1);
  for (const action of ["list", "delegate", 1]) {
    assert.throws(() => parseSubagentToolRequest({ action, tasks }), /Invalid subagent request/u);
  }
});

test("two no-capability scouts need no model-supplied resource budget", () => {
  const delegated = tool();
  const validate = new Ajv().compile(delegated.parameters as object);
  const noCapabilityRhymes = {
    capabilities: { workspaceRead: false, web: false, mcp: [] },
    tasks: [
      { role: "scout", label: "Cat rhyme", task: "Write a four-line rhyme about a cat." },
      { role: "scout", label: "Moon rhyme", task: "Write a four-line rhyme about the moon." },
    ],
  };

  assert.equal(validate(noCapabilityRhymes), true);
  assert.equal(validate({ ...noCapabilityRhymes, deadlineMs: 60_000 }), false);
  assert.match(delegated.description, /read-only task may request maxTurns/u);
  assert.match(delegated.description, /Never send execution, deadline, or other budget fields/u);
  assert.equal(
    validate({ ...noCapabilityRhymes, tasks: [{ ...noCapabilityRhymes.tasks[0], maxTurns: 128 }] }),
    true,
  );
  assert.equal(
    validate({ ...noCapabilityRhymes, tasks: [{ ...noCapabilityRhymes.tasks[0], maxTurns: 129 }] }),
    false,
  );
  assert.match(delegated.description, /infers only their exact union/u);
  assert.match(delegated.description, /read-only role defaults/u);
});

test("implementer role is advertised only when a write or shell lane is requestable", () => {
  const implementerTask = {
    tasks: [{ role: "implementer", label: "Code", task: "Update one file." }],
  };
  // Flags off, read-only turn, or V1 rollback: both lanes are unavailable, so
  // a coding child could only receive read tools. Do not offer the role.
  const readOnly = tool();
  assert.equal(new Ajv().compile(readOnly.parameters as object)(implementerTask), false);
  assert.doesNotMatch(JSON.stringify(readOnly.parameters), /implementer/u);
  assert.doesNotMatch(readOnly.description, /implementer requests workspace writes/u);
  assert.match(readOnly.description, /implementer role is unavailable/u);
  for (const enabled of [tool(true), tool(false, false, true), tool(true, false, true)]) {
    assert.equal(new Ajv().compile(enabled.parameters as object)(implementerTask), true);
    assert.match(enabled.description, /scout\/planner\/reviewer read-only/u);
    assert.match(enabled.description, /implementer requests workspace writes and shell/u);
  }
});

test("Phase 5E exposes shell only after the complete positive production gate", async () => {
  const requestWithShell = {
    ...request("docs", "lookup"),
    capabilities: { ...request("docs", "lookup").capabilities, shell: true },
  };
  assert.equal(
    new Ajv().compile(tool(false, false, false).parameters as object)(requestWithShell),
    false,
  );
  const enabled = tool(false, false, true);
  assert.equal(new Ajv().compile(enabled.parameters as object)(requestWithShell), true);
  assert.match(enabled.description, /full-host execution/u);
  assert.match(enabled.description, /not OS-sandboxed or rolled back/u);
  const [llm, assembly, runner] = await Promise.all([
    readFile(new URL("../llm-client.ts", import.meta.url), "utf8"),
    readFile(new URL("./subagent-tool-assembly.ts", import.meta.url), "utf8"),
    readFile(new URL("./subagent-child-runner.ts", import.meta.url), "utf8"),
  ]);
  assert.match(llm, /subagentChildShellEnabled/u);
  assert.match(llm, /await access\(subagentShellBinary\)/u);
  assert.match(assembly, /createSubagentShellTool/u);
  assert.match(runner, /prepareShellApproval/u);
});

test("Phase 6A schema remains inert unless the Phase 6B gate is enabled", async () => {
  const requestWithDelegate = {
    ...request("docs", "lookup"),
    capabilities: { ...request("docs", "lookup").capabilities, delegate: true },
  };
  for (const delegated of [tool(), tool(true, true, true)]) {
    assert.equal(new Ajv().compile(delegated.parameters as object)(requestWithDelegate), false);
    assert.doesNotMatch(JSON.stringify(delegated.parameters), /"delegate"/u);
  }
  const productionSources = await Promise.all(
    [
      "../llm-client.ts",
      "./subagent-tool.ts",
      "./subagent-tool-assembly.ts",
      "./subagent-child-runner.ts",
    ].map((path) => readFile(new URL(path, import.meta.url), "utf8")),
  );
  for (const source of productionSources) {
    assert.doesNotMatch(source, /subagent-nesting-core/u);
  }
});

test("Phase 6B exposes delegate only behind its exact production schema gate", () => {
  const requestWithDelegate = {
    ...request("docs", "lookup"),
    capabilities: { ...request("docs", "lookup").capabilities, delegate: true },
  };
  assert.equal(
    new Ajv().compile(tool(false, false, false, false).parameters)(requestWithDelegate),
    false,
  );
  const enabled = tool(false, false, false, true);
  assert.equal(new Ajv().compile(enabled.parameters)(requestWithDelegate), true);
  assert.match(enabled.description, /depth-1 child/u);
  assert.match(enabled.description, /fresh context by default/u);
  assert.match(enabled.description, /explicit immutable user-visible fork/u);
  assert.match(enabled.description, /depth-2 children cannot delegate/u);
});

test("model-facing MCP copy is truthful about server-declared read-only metadata", () => {
  const delegated = tool();
  assert.match(delegated.description, /server-declared read-only MCP/u);
  assert.match(delegated.description, /configured server controls the actual effect/u);
  assert.doesNotMatch(
    delegated.description,
    /(?:^|\s)listed read-only MCP|Requestable read-only MCP/u,
  );
  assert.match(JSON.stringify(delegated.parameters), /server-declared read-only/u);
});

test("task-label schema matches renderer-safe attended approval labels", () => {
  const validate = new Ajv().compile(tool(true).parameters as object);
  for (const label of [" Leading", "Trailing ", "Bi\u202edi", "Bad\nline"]) {
    assert.equal(
      validate({
        ...request("docs", "lookup"),
        tasks: [{ role: "scout", label, task: "Inspect one source" }],
      }),
      false,
    );
  }
  assert.equal(
    validate({
      ...request("docs", "lookup"),
      tasks: [{ role: "scout", label: "Safe label", task: "Inspect one source" }],
    }),
    true,
  );
});

test("workspace-write schema exposure is positive, rollbackable, and truthful about attended tools", () => {
  const disabled = tool();
  const disabledValidate = new Ajv().compile(disabled.parameters as object);
  assert.equal(
    disabledValidate({
      ...request("docs", "lookup"),
      capabilities: {
        ...request("docs", "lookup").capabilities,
        workspaceWrite: true,
      },
    }),
    false,
  );
  assert.doesNotMatch(disabled.description, /workspace-write/u);

  const enabled = tool(true);
  const enabledValidate = new Ajv().compile(enabled.parameters as object);
  assert.equal(
    enabledValidate({
      ...request("docs", "lookup"),
      capabilities: {
        ...request("docs", "lookup").capabilities,
        workspaceWrite: true,
      },
    }),
    true,
  );
  const edits = {
    tasks: [
      {
        role: "scout",
        label: "Update notes",
        task: "Edit the notes",
        capabilities: { workspaceRead: true, workspaceWrite: true },
      },
      { role: "scout", label: "Read notes", task: "Review the notes" },
    ],
  };
  assert.equal(enabledValidate(edits), true);
  const parsed = parseSubagentToolRequest(edits);
  const [writer, reader] = parsed.tasks.map((task) =>
    effectiveSubagentTaskCapabilities(parsed, task),
  );
  assert.equal(writer?.workspaceWrite, true);
  assert.ok(!writer?.shell && !writer?.web && writer?.mcp.length === 0);
  assert.equal(reader?.workspaceRead, true);
  assert.equal(reader?.workspaceWrite, false);
  assert.match(enabled.description, /positive foreground authority request/u);
  assert.match(enabled.description, /Only write_file\/edit_file calls are exposed/u);
  assert.match(JSON.stringify(enabled.parameters), /run-scoped grant/u);
});

test("read-only parent schema omits write requests over a full stored workspace", () => {
  const writeEnabled = subagentWorkspaceWriteAllowedForGeneration({
    subagentsAllowed: true,
    childWriteRollout: true,
    v2StoreSelected: true,
    workspacePermission: "full",
    generationPermission: "read-only",
  });
  assert.equal(writeEnabled, false);
  const delegated = tool(writeEnabled);
  assert.doesNotMatch(JSON.stringify(delegated.parameters), /workspaceWrite/u);
  assert.doesNotMatch(delegated.description, /workspace-write/u);
});

test("Phase 5C exposes only exact rollback-gated mutation requests", async () => {
  const disabled = new Ajv().compile(tool(true).parameters as object);
  const mutationRequest = {
    ...request("docs", "lookup"),
    capabilities: {
      ...request("docs", "lookup").capabilities,
      mcpMutations: [{ serverId: "docs", tools: ["publish"] }],
    },
  };
  assert.equal(disabled(mutationRequest), false);
  assert.doesNotMatch(JSON.stringify(tool(true).parameters), /mcpMutations/u);

  // The lane of each named tool is checked by the host against its live
  // inventory, not by the declaration (request-capabilities-v2 tests).
  const validate = new Ajv().compile(tool(true, true).parameters as object);
  assert.equal(validate(mutationRequest), true);
  assert.match(JSON.stringify(tool(true, true).parameters), /mcpMutations/u);
  assert.match(tool(true, true).description, /never retries automatically/u);
  assert.match(tool(true, true).description, /rollback is unavailable/u);

  const [llm, assembly, schema, mutationApproval, mutationBroker] = await Promise.all([
    readFile(new URL("../llm-client.ts", import.meta.url), "utf8"),
    readFile(new URL("./subagent-tool-assembly.ts", import.meta.url), "utf8"),
    readFile(new URL("./subagent-tool.ts", import.meta.url), "utf8"),
    readFile(new URL("./subagent-mcp-mutation-approval.ts", import.meta.url), "utf8"),
    readFile(new URL("./subagent-mcp-mutation.ts", import.meta.url), "utf8"),
  ]);
  assert.match(llm, /subagentChildMcpMutationsEnabled/u);
  assert.match(llm, /projectRequestableSubagentMcpMutationInventoryV2/u);
  assert.match(assembly, /createSubagentMcpMutationToolsV2/u);
  assert.match(schema, /mcpMutations/u);
  assert.doesNotMatch(mutationApproval, /callTool\(|createReadOnlySubagentMcpTools/u);
  assert.match(mutationBroker, /dispatchRaw/u);
  assert.match(mutationBroker, /markEffectDispatchStarted/u);
});

test("llm-client resolves write rollout before schema and authority exposure", async () => {
  const source = await readFile(new URL("../llm-client.ts", import.meta.url), "utf8");
  assert.match(source, /const childWriteRollout = subagentChildWriteEnabled\(\)/u);
  assert.match(source, /subagentWorkspaceWriteAllowedForGeneration/u);
  assert.match(source, /generationPermission: permission/u);
  assert.match(source, /subagentRunStore\.selection === "v2"/u);
  assert.match(source, /writeEnabled: subagentWriteEnabled/u);
  assert.match(
    source,
    /projectRequestableSubagentMcpInventoryV2\(subagentMcpInventory\),\s+subagentWriteEnabled,\s+childMcpMutationsRollout/u,
  );
});

const modelChoices = {
  models: [
    {
      providerId: "anthropic",
      providerLabel: "Anthropic",
      modelId: "claude-sonnet",
      modelLabel: "Claude Sonnet",
    },
    {
      providerId: "openrouter",
      providerLabel: "OpenRouter",
      modelId: "qwen/qwen3",
      modelLabel: "Qwen 3",
    },
  ],
  efforts: ["off", "low", "medium"] as const,
};

function modelTool(withChoices: boolean) {
  return createSubagentTool(
    { execute: async () => "done" } as unknown as SubagentSupervisor,
    [],
    false,
    [],
    false,
    false,
    withChoices ? modelChoices : undefined,
  );
}

const scoutTask = (extra: Record<string, unknown> = {}) => ({
  tasks: [{ role: "scout", label: "Inspect", task: "Inspect one source", ...extra }],
});

test("per-task model and effort stay optional and the models come from action list", async () => {
  const validate = new Ajv().compile(modelTool(true).parameters as object);
  assert.equal(validate(scoutTask()), true);
  assert.equal(validate(scoutTask({ model: "openrouter/qwen/qwen3", effort: "low" })), true);
  assert.equal(validate(scoutTask({ effort: "extreme" })), false);
  const description = modelTool(true).description;
  assert.match(description, /Omit model and effort unless the user asks/u);
  // The model list is not in the declaration, so a new provider leaves it unchanged.
  assert.doesNotMatch(description, /qwen/u);
  const listed = await modelTool(true).execute("call-1", { action: "list" });
  const inventory = JSON.parse(listed.content[0]?.type === "text" ? listed.content[0].text : "");
  assert.equal(inventory.currentModel, "anthropic/claude-sonnet");
  assert.deepEqual(
    inventory.models.map((entry: { model: string }) => entry.model),
    ["anthropic/claude-sonnet", "openrouter/qwen/qwen3"],
  );
  assert.deepEqual(inventory.efforts, ["off", "low", "medium"]);
});

test("model and effort are hidden when only the parent model is allowed", () => {
  const delegated = modelTool(false);
  const validate = new Ajv().compile(delegated.parameters as object);
  assert.equal(validate(scoutTask()), true);
  assert.equal(validate(scoutTask({ model: "anthropic/claude-sonnet" })), false);
  assert.equal(validate(scoutTask({ effort: "low" })), false);
  assert.doesNotMatch(delegated.description, /optional model/u);
});

test("lazy listMcpInventory and listMcpMutationInventory only run on action list", async () => {
  let mcpCalls = 0;
  let mutationCalls = 0;
  let executeCalls = 0;
  const tool = createSubagentTool(
    {
      execute: async () => {
        executeCalls++;
        return "done";
      },
    } as unknown as SubagentSupervisor,
    [],
    false,
    [],
    false,
    false,
    undefined,
    {
      mcpMutationsDeclared: true,
      listMcpInventory: async () => {
        mcpCalls++;
        return [{ serverId: "docs", serverName: "Docs", tools: ["read"] }];
      },
      listMcpMutationInventory: async () => {
        mutationCalls++;
        return [{ serverId: "docs", serverName: "Docs", tools: ["publish"] }];
      },
    },
  );

  assert.equal(mcpCalls, 0);
  assert.equal(mutationCalls, 0);

  await tool.execute("call-launch", scoutTask());
  assert.equal(executeCalls, 1);
  assert.equal(mcpCalls, 0);
  assert.equal(mutationCalls, 0);

  const listed = await tool.execute("call-list", { action: "list" });
  const inventory = JSON.parse(listed.content[0]?.type === "text" ? listed.content[0].text : "");
  assert.equal(mcpCalls, 1);
  assert.equal(mutationCalls, 1);
  assert.deepEqual(inventory.mcp, [{ serverId: "docs", tools: ["read"] }]);
  assert.deepEqual(inventory.mcpMutations, [{ serverId: "docs", tools: ["publish"] }]);
});
