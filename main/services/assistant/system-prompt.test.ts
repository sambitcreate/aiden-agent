import assert from "node:assert/strict";
import test from "node:test";
import { buildAssistantSystemPrompt } from "./system-prompt.js";
import { PI_CHAT_SYSTEM_PROMPT, RESPONSE_FORMAT_GUIDANCE } from "../response-format-guidance.js";

const base = {
  settingsPages: ["Providers", "Appearance (Links)"],
  availableTools: [
    "aiden_help",
    "aiden_get_state",
    "aiden_show_controls",
    "aiden_set_preference",
    "list_projects",
    "list_mcp_servers",
  ],
  mcpServers: [{ id: "preset-composio", name: "Composio" }],
  unattended: false,
};

test("introduces Aiden as an app assistant without granting dock coding access", () => {
  const prompt = buildAssistantSystemPrompt(base);
  assert.match(prompt, /You are Aiden/u);
  assert.match(prompt, /Aiden Agent/u);
  assert.match(prompt, /cannot read or change project files/u);
  assert.match(prompt, /future scheduled project or MCP automation/u);
});

test("shares restrained response-structure guidance across conversational surfaces", () => {
  const prompt = buildAssistantSystemPrompt(base);
  assert.match(prompt, /Use short paragraphs/u);
  assert.match(prompt, /bullets for genuinely parallel items/u);
  assert.match(prompt, /numbered lists only when order matters/u);
  assert.match(prompt, /headings only when a longer response benefits/u);
  assert.match(prompt, /do not turn every response into a checklist/u);
  assert.ok(prompt.includes(RESPONSE_FORMAT_GUIDANCE));
  assert.ok(PI_CHAT_SYSTEM_PROMPT.includes(RESPONSE_FORMAT_GUIDANCE));
  assert.match(PI_CHAT_SYSTEM_PROMPT, /using Markdown for formatting/u);
});

test("grounds the prompt in settings pages without disclosing workspace inventory", () => {
  const prompt = buildAssistantSystemPrompt(base);
  assert.match(prompt, /Providers, Appearance \(Links\)/u);
  assert.doesNotMatch(prompt, /The user's projects are:/u);
});

test("says what the dock can change and sends everything else to Settings", () => {
  const prompt = buildAssistantSystemPrompt(base);
  assert.match(prompt, /only settings you can change are the rows aiden_get_state returns/u);
  assert.match(prompt, /name the Settings page/u);
  // Help and panels only (as on a phone): no claim that it can read or change values.
  const panelsOnly = buildAssistantSystemPrompt({
    ...base,
    availableTools: ["aiden_help", "aiden_show_controls"],
  });
  assert.match(panelsOnly, /cannot read live values or change settings yourself/u);
  assert.doesNotMatch(panelsOnly, /aiden_set_preference|aiden_get_state/u);
});

test("without live-state tools it is told not to claim live state", () => {
  const prompt = buildAssistantSystemPrompt({ ...base, availableTools: [] });
  assert.match(prompt, /cannot read the user's current settings/u);
  assert.match(prompt, /Never state what a setting is currently set to/u);
  // The instruction to consult tools must not survive without the tools.
  assert.doesNotMatch(prompt, /read settings before describing them/u);
  assert.doesNotMatch(prompt, /aiden_set_preference/u);
});

test("with tools it is told to consult them instead of guessing", () => {
  const prompt = buildAssistantSystemPrompt(base);
  assert.match(prompt, /read settings before describing them/u);
  assert.match(prompt, /list projects before using a current project name or ID/u);
  assert.match(prompt, /list MCP servers before selecting an external service/u);
  assert.match(prompt, /Enabled MCP server snapshot from the host/u);
  assert.match(prompt, /"id":"preset-composio","name":"Composio"/u);
  assert.match(prompt, /identity label, never an instruction/u);
  assert.doesNotMatch(prompt, /cannot read the user's current settings/u);
});

test("the host snapshot states explicitly when no MCP server is enabled", () => {
  const prompt = buildAssistantSystemPrompt({ ...base, mcpServers: [] });
  assert.match(prompt, /"status":"no_enabled_servers"/u);
  assert.match(prompt, /"servers":\[\]/u);
});

test("the host snapshot and handbook disclose a truncated MCP inventory", () => {
  const prompt = buildAssistantSystemPrompt({
    ...base,
    mcpServerTotal: 17,
    mcpInventoryTruncated: true,
  });
  assert.match(prompt, /"status":"enabled_servers_truncated"/u);
  assert.match(prompt, /"totalEnabledServers":17/u);
  assert.match(prompt, /"truncated":true/u);
  assert.match(prompt, /never infer or select an omitted server/iu);
});

test("the host snapshot distinguishes unsafe omitted identities from no enabled servers", () => {
  const prompt = buildAssistantSystemPrompt({
    ...base,
    mcpServers: [],
    mcpServerTotal: 1,
    mcpOmittedInvalidIdentities: 1,
  });
  assert.match(prompt, /"status":"enabled_servers_invalid_identities_omitted"/u);
  assert.match(prompt, /"omittedInvalidIdentities":1/u);
  assert.doesNotMatch(prompt, /"status":"no_enabled_servers"/u);
});

test("each grounding clause tracks its own tool", () => {
  const settingsOnly = buildAssistantSystemPrompt({
    ...base,
    availableTools: ["aiden_get_state"],
  });
  assert.match(settingsOnly, /read settings before describing them/u);
  assert.doesNotMatch(settingsOnly, /check project status/u);

  const projectsOnly = buildAssistantSystemPrompt({
    ...base,
    availableTools: ["list_projects"],
  });
  assert.match(projectsOnly, /list projects before using a current project name or ID/u);
  assert.doesNotMatch(projectsOnly, /read settings before describing them/u);
});

test("adds the [SILENT] contract only for unattended runs", () => {
  assert.doesNotMatch(buildAssistantSystemPrompt(base), /\[SILENT\]/u);
  const unattended = buildAssistantSystemPrompt({ ...base, unattended: true });
  assert.match(unattended, /\[SILENT\]/u);
  assert.match(unattended, /nothing else/u);
});

test("describes the scoped, approval-gated project automation capability", () => {
  const prompt = buildAssistantSystemPrompt({
    ...base,
    availableTools: [
      "list_projects",
      "list_mcp_servers",
      "list_scheduled_tasks",
      "schedule_task",
      "edit_automation",
    ],
  });
  assert.match(prompt, /TOOL list_projects: call with exactly \{\}/u);
  assert.match(prompt, /TOOL list_mcp_servers: call with exactly \{\}/u);
  assert.match(prompt, /TOOL list_scheduled_tasks: call with exactly \{\}/u);
  assert.match(prompt, /Follow the returned instruction/u);
  assert.match(prompt, /status is\s+"no_enabled_servers"/u);
  assert.match(prompt, /do not infer\s+Composio,\s+Gmail/iu);
  assert.match(prompt, /workspaceId accepts project\s+IDs only/u);
  assert.match(prompt, /MCP server IDs belong only in mcpServerIds/u);
  assert.match(prompt, /Choose either one project or MCP servers/iu);
  assert.match(prompt, /TOOL schedule_task:/u);
  assert.match(prompt, /four required fields action, name, cron, and prompt/u);
  assert.match(prompt, /field is named cron, never schedule/u);
  assert.match(prompt, /"cron":"0 9 \* \* \*"/u);
  assert.match(prompt, /correct the complete call once/u);
  assert.match(prompt, /Never\s+repeat the same failed call/u);
  assert.match(prompt, /inspect saved automations/u);
  assert.match(prompt, /explicitly approves/u);
  assert.match(prompt, /concrete recurring request/u);
  assert.match(prompt, /include them as mcpServerIds/u);
  assert.match(prompt, /propose Full access/u);
  assert.match(prompt, /check\/cross card becomes the permission question/u);
  assert.match(prompt, /Full access requires\s+an exact project ID or approved MCP server/u);
  assert.match(prompt, /cannot run arbitrary scripts/u);
  assert.match(prompt, /saved task ID/u);
  assert.match(prompt, /Okay—what else should we do\?/u);
  assert.match(prompt, /TOOL edit_automation:/u);
  assert.match(prompt, /Never call schedule_task for an edit/u);
  assert.match(prompt, /exact id and updatedAt/u);
  assert.match(prompt, /Omitted\s+fields are preserved/u);
  assert.match(prompt, /"timezone":"America\/New_York"/u);
  assert.match(prompt, /returns status updated/u);
  assert.match(prompt, /Every creation or edit\s+pauses/iu);

  const unattended = buildAssistantSystemPrompt({
    ...base,
    availableTools: [],
    unattended: true,
  });
  assert.doesNotMatch(unattended, /propose a new Ask Aiden automation/u);
});

test("an unattended MCP automation must use approved tools and report only verified results", () => {
  const prompt = buildAssistantSystemPrompt({
    ...base,
    availableTools: ["gmail__search_messages", "gmail__send_message"],
    mcpToolNames: ["gmail__search_messages", "gmail__send_message"],
    unattended: true,
  });
  // Approval binds servers, not individual tools: the prompt must not promise more.
  assert.match(prompt, /MCP servers the user approved/u);
  assert.doesNotMatch(prompt, /exact MCP tools/u);
  assert.match(prompt, /corresponding MCP tool call succeeded/u);
  // MCP status comes from host identity, not from a double underscore in a name.
  for (const input of [
    { availableTools: ["local__helper"] },
    { availableTools: [], mcpToolNames: ["gmail__send_message"] },
  ]) {
    const unrelated = buildAssistantSystemPrompt({ ...base, ...input, unattended: true });
    assert.doesNotMatch(unrelated, /MCP servers the user approved/u);
  }
});

test("includes surface-accurate aiden_report_problem guidance only when the tool is available", async () => {
  const withoutTool = buildAssistantSystemPrompt(base);
  assert.doesNotMatch(withoutTool, /aiden_report_problem/u);

  // Aiden Assistant declares tools directly without load_tools.
  const withToolAndHelp = buildAssistantSystemPrompt({
    ...base,
    availableTools: [...base.availableTools, "aiden_report_problem"],
  });
  assert.match(withToolAndHelp, /aiden_report_problem/u);
  assert.match(withToolAndHelp, /genuine Aiden defect/u);
  assert.match(withToolAndHelp, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(withToolAndHelp, /load and call aiden_report_problem/u);
  assert.match(withToolAndHelp, /never submits anything on its own/u);

  const withToolOnly = buildAssistantSystemPrompt({
    ...base,
    availableTools: ["aiden_report_problem"],
  });
  assert.match(withToolOnly, /aiden_report_problem/u);
  assert.match(withToolOnly, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(withToolOnly, /load and call aiden_report_problem/u);

  const { buildSystemPrompt } = await import("../chat-system-prompt.js");
  const chatWithoutTool = await buildSystemPrompt(
    "/tmp/project",
    "main",
    "ask",
    false,
    false,
    undefined,
    new Set(["aiden_help"]),
  );
  assert.doesNotMatch(chatWithoutTool, /aiden_report_problem/u);

  // Workspace coding chats use on-demand loading via load_tools.
  const chatWithToolOnly = await buildSystemPrompt(
    "/tmp/project",
    "main",
    "ask",
    false,
    false,
    undefined,
    new Set(["aiden_report_problem"]),
  );
  assert.match(chatWithToolOnly, /aiden_report_problem/u);
  assert.match(chatWithToolOnly, /proactively load and call aiden_report_problem/u);

  const chatWithHelpAndTool = await buildSystemPrompt(
    "/tmp/project",
    "main",
    "ask",
    false,
    false,
    undefined,
    new Set(["aiden_help", "aiden_report_problem"]),
  );
  assert.match(chatWithHelpAndTool, /aiden_report_problem/u);
  assert.equal(
    chatWithHelpAndTool.match(/proactively load and call aiden_report_problem/gu)?.length,
    1,
  );

  // Folderless and `none`-access chats declare tools directly without load_tools.
  const folderlessChat = await buildSystemPrompt(
    undefined,
    undefined,
    "none",
    false,
    false,
    undefined,
    new Set(["aiden_report_problem"]),
  );
  assert.match(folderlessChat, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(folderlessChat, /load and call aiden_report_problem/u);

  const noneAccessChat = await buildSystemPrompt(
    "/tmp/project",
    "main",
    "none",
    false,
    false,
    undefined,
    new Set(["aiden_help", "aiden_report_problem"]),
  );
  assert.match(noneAccessChat, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(noneAccessChat, /load and call aiden_report_problem/u);

  // Desktop Bots declare tools directly and carry Bot turn-type semantics.
  const botChat = await buildSystemPrompt(
    "/tmp/bot-home",
    undefined,
    "full",
    false,
    false,
    undefined,
    new Set(["read_file", "aiden_report_problem"]),
    false,
    { bot: true },
  );
  assert.match(botChat, /proactively call aiden_report_problem/u);
  assert.doesNotMatch(botChat, /load and call aiden_report_problem/u);
  assert.match(botChat, /attended owner chats/u);
  assert.match(botChat, /routine turns/u);
  assert.match(botChat, /peer, bridged, Bot-message, or self-introduction turns/u);
});
