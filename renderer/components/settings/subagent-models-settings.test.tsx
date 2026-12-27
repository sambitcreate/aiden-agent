import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import type { AppSettings, Provider } from "../../lib/types";
import type { SubagentAgentsListResponse } from "../../shared/subagent-agents";
import { SubagentModelsSettings } from "./subagent-models-settings";

afterEach(cleanup);

const PROVIDERS: Provider[] = [
  {
    id: "anthropic",
    label: "Anthropic",
    kind: "anthropic",
    baseUrl: "https://api.anthropic.com",
    needsKey: true,
    hasKey: true,
    models: ["claude-sonnet-4", "claude-haiku-4"],
  } as unknown as Provider,
  {
    id: "openai",
    label: "OpenAI",
    kind: "openai",
    baseUrl: "https://api.openai.com/v1",
    needsKey: true,
    hasKey: true,
    models: ["gpt-4.1-mini"],
  } as unknown as Provider,
];

const AGENTS_LIST: SubagentAgentsListResponse = {
  enabled: true,
  agents: [
    {
      id: "builtin:scout",
      source: "builtin",
      name: "scout",
      baseRole: "scout",
      description: "Read-only investigator.",
      status: "approved",
      shadowsBuiltin: false,
    },
    {
      id: "project:ws-1:security-auditor.md",
      source: "project",
      name: "security-auditor",
      baseRole: "reviewer",
      description: "Audits auth paths.",
      status: "approved",
      shadowsBuiltin: false,
      relativePath: "security-auditor.md",
      workspaceId: "ws-1",
      workspaceName: "Core",
    },
    {
      id: "project:ws-1:unapproved-agent.md",
      source: "project",
      name: "unapproved-agent",
      baseRole: "scout",
      description: "Waiting approval.",
      status: "waiting-for-approval",
      shadowsBuiltin: false,
      relativePath: "unapproved-agent.md",
      workspaceId: "ws-1",
      workspaceName: "Core",
    },
  ],
};

function mount(initialSettings: AppSettings = {}) {
  let currentSettings: AppSettings = structuredClone(initialSettings);
  const calls = installBotTestIpc({
    "settings:get": () => currentSettings,
    "providers:list": () => PROVIDERS,
    "subagents:agents:list": () => AGENTS_LIST,
    "settings:setSubagentModels": (payload: unknown) => {
      const next = structuredClone(currentSettings);
      if (payload === null) delete next.subagentModels;
      else next.subagentModels = payload as AppSettings["subagentModels"];
      currentSettings = next;
      return currentSettings;
    },
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <SubagentModelsSettings />
    </QueryClientProvider>,
  );
  const callsTo = (channel: string) =>
    calls.filter((call) => call.channel === channel).map((call) => call.args);
  return { callsTo, getSettings: () => currentSettings };
}

test("renders Defaults expanded and folds Role and agent overrides, Allowed models, and Advanced by default", async () => {
  mount();
  await screen.findByText("security-auditor");

  screen.getByText("Defaults");
  const rolesDetails = screen.getByText("Role and agent overrides").closest("details");
  assert.ok(rolesDetails);
  assert.equal(rolesDetails.open, false);
  screen.getByText("Using defaults");

  screen.getByText("Scout");
  screen.getByText("Planner");
  screen.getByText("Reviewer");
  screen.getByText("Implementer");
  screen.getByText("security-auditor");
  assert.equal(screen.queryByText("unapproved-agent"), null);

  const allowedDetails = screen.getByText("Allowed models").closest("details");
  assert.ok(allowedDetails);
  assert.equal(allowedDetails.open, false);

  const advancedDetails = screen.getByText("Advanced").closest("details");
  assert.ok(advancedDetails);
  assert.equal(advancedDetails.open, false);
});

test("auto-expands Role and agent overrides and Allowed models with dynamic summaries when non-default values exist", async () => {
  mount({
    subagentModels: {
      roles: {
        scout: { model: "anthropic/claude-haiku-4", locked: true },
        reviewer: { effort: "high" },
      },
      modelScope: {
        mode: "selected",
        patterns: ["anthropic/claude-*", "inherit"],
        strict: true,
      },
    },
  });
  await screen.findByText("security-auditor");

  const rolesDetails = screen.getByText("Role and agent overrides").closest("details");
  assert.ok(rolesDetails);
  assert.equal(rolesDetails.open, true);
  screen.getByText("2 overrides · 1 locked");

  const allowedDetails = screen.getByText("Allowed models").closest("details");
  assert.ok(allowedDetails);
  assert.equal(allowedDetails.open, true);
  screen.getByText("Only matching patterns · 2 patterns · Strict mode");
});

test("edits modelScope patterns, strict mode, and Advanced response-model verification + aliases via settings:setSubagentModels", async () => {
  const { callsTo } = mount();
  await screen.findByText("security-auditor");

  // Open Allowed models disclosure and select "Only matching patterns" RadioChoiceCard.
  fireEvent.click(screen.getByText("Allowed models"));
  fireEvent.click(screen.getByRole("radio", { name: "Only matching patterns" }));
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 1));
  assert.deepEqual(callsTo("settings:setSubagentModels")[0]?.[0], {
    modelScope: { mode: "selected" },
  });

  // Add glob pattern + quick-add inherit + slider.
  const patternInput = await screen.findByLabelText("Allowed model pattern");
  fireEvent.change(patternInput, { target: { value: "anthropic/claude-*" } });
  fireEvent.click(screen.getByRole("button", { name: "Add pattern" }));
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 2));
  assert.deepEqual(callsTo("settings:setSubagentModels")[1]?.[0], {
    modelScope: { mode: "selected", patterns: ["anthropic/claude-*"] },
  });

  fireEvent.click(screen.getByRole("button", { name: "+ inherit" }));
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 3));
  assert.deepEqual(callsTo("settings:setSubagentModels")[2]?.[0], {
    modelScope: { mode: "selected", patterns: ["anthropic/claude-*", "inherit"] },
  });

  fireEvent.click(screen.getByRole("button", { name: "+ slider" }));
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 4));
  assert.deepEqual(callsTo("settings:setSubagentModels")[3]?.[0], {
    modelScope: { mode: "selected", patterns: ["anthropic/claude-*", "inherit", "slider"] },
  });

  // Toggle Strict mode on.
  fireEvent.click(screen.getByRole("switch", { name: "Strict mode" }));
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 5));
  assert.deepEqual(callsTo("settings:setSubagentModels")[4]?.[0], {
    modelScope: {
      mode: "selected",
      patterns: ["anthropic/claude-*", "inherit", "slider"],
      strict: true,
    },
  });

  // Expand Advanced disclosure, reject wildcard alias, then add exact alias.
  fireEvent.click(screen.getByText("Advanced"));
  const keyInput = await screen.findByLabelText("Requested provider/model");
  const valueInput = screen.getByLabelText("Expected response model ID");

  fireEvent.change(keyInput, { target: { value: "anthropic/claude-sonnet-4" } });
  fireEvent.change(valueInput, { target: { value: "claude-*" } });
  fireEvent.click(screen.getByRole("button", { name: "Add alias" }));
  assert.ok(screen.getAllByText(/without wildcards/u).length > 0);
  assert.equal(callsTo("settings:setSubagentModels").length, 5);

  fireEvent.change(valueInput, { target: { value: "claude-sonnet-4-20250514" } });
  fireEvent.click(screen.getByRole("button", { name: "Add alias" }));
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 6));
  assert.deepEqual(callsTo("settings:setSubagentModels")[5]?.[0], {
    modelScope: {
      mode: "selected",
      patterns: ["anthropic/claude-*", "inherit", "slider"],
      strict: true,
    },
    modelResponseAliases: {
      "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"],
    },
  });

  // Never calls generic settings:set or models.dev catalog refresh.
  assert.equal(callsTo("settings:set").length, 0);
  assert.equal(callsTo("providers:refreshModelsDev").length, 0);
});

test("opens InfoHint tooltips for model lock, allowed model patterns, and strict mode", async () => {
  mount();
  await screen.findByText("security-auditor");

  fireEvent.click(screen.getByText("Role and agent overrides"));
  const lockHint = screen.getByRole("button", { name: "About model lock" });
  fireEvent.click(lockHint);
  assert.match((await screen.findByRole("tooltip")).textContent ?? "", /overriding/i);
  fireEvent.keyDown(lockHint, { key: "Escape" });

  fireEvent.click(screen.getByText("Allowed models"));
  const patternHint = screen.getByRole("button", { name: "About allowed model patterns" });
  fireEvent.keyDown(patternHint, { key: " " });
  assert.match((await screen.findByRole("tooltip")).textContent ?? "", /inherit.*slider/i);
  fireEvent.keyDown(patternHint, { key: "Escape" });

  const strictHint = screen.getByRole("button", { name: "About strict mode" });
  fireEvent.click(strictHint);
  assert.match((await screen.findByRole("tooltip")).textContent ?? "", /silent fallback/i);
});

test("preserves maxEffort across saves in Settings → Subagents → Models & Scope (#181-1)", async () => {
  const { callsTo } = mount({
    subagentModels: {
      maxEffort: "medium",
      defaultModel: "anthropic/claude-haiku-4",
    },
  });
  await screen.findByText("security-auditor");

  fireEvent.click(screen.getByText("Allowed models"));
  fireEvent.click(screen.getByRole("switch", { name: "Strict mode" }));
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 1));
  assert.deepEqual(callsTo("settings:setSubagentModels")[0]?.[0], {
    defaultModel: "anthropic/claude-haiku-4",
    maxEffort: "medium",
    modelScope: { mode: "all", strict: true },
  });
});

test("counts only approved custom agent overrides in the role summary", async () => {
  mount({
    subagentModels: {
      customAgents: {
        "security-auditor": { model: "anthropic/claude-haiku-4", locked: true },
        "unapproved-agent": { model: "openai/gpt-4.1-mini" },
        "revoked-agent": { effort: "high" },
      },
    },
  });
  await screen.findByText("security-auditor");

  const rolesDetails = screen.getByText("Role and agent overrides").closest("details");
  assert.ok(rolesDetails);
  assert.equal(rolesDetails.open, true);
  screen.getByText("1 override · 1 locked");
  assert.equal(screen.queryByText("unapproved-agent"), null);
  assert.equal(screen.queryByText("revoked-agent"), null);
});

test("auto-expands Advanced when verification is off, auto-resume is off, or response aliases exist", async () => {
  mount({ subagentModels: { verifyResponseModel: false } });
  await screen.findByText("security-auditor");
  let advancedDetails = screen.getByText("Advanced").closest("details");
  assert.ok(advancedDetails);
  assert.equal(advancedDetails.open, true);
  screen.getByText(/Verification off/u);

  cleanup();
  mount({ subagentModels: { autoResumeOnReopen: false } });
  await screen.findByText("security-auditor");
  advancedDetails = screen.getByText("Advanced").closest("details");
  assert.ok(advancedDetails);
  assert.equal(advancedDetails.open, true);
  screen.getByText(/Auto-resume off/u);

  cleanup();
  mount({
    subagentModels: {
      modelResponseAliases: { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] },
    },
  });
  await screen.findByText("security-auditor");
  advancedDetails = screen.getByText("Advanced").closest("details");
  assert.ok(advancedDetails);
  assert.equal(advancedDetails.open, true);
  screen.getByText(/1 alias rule/u);
  screen.getByText("anthropic/claude-sonnet-4 → claude-sonnet-4-20250514");
});

test("surfaces inline pattern and alias errors in their disclosure summaries when collapsed", async () => {
  mount();
  await screen.findByText("security-auditor");

  fireEvent.click(screen.getByText("Allowed models"));
  fireEvent.click(screen.getByRole("radio", { name: "Only matching patterns" }));
  fireEvent.click(await screen.findByRole("button", { name: "Add pattern" }));
  screen.getByText("Enter a pattern such as anthropic/claude-*, inherit, or slider.");
  let details = screen.getByText("Allowed models").closest("details");
  assert.ok(details);
  fireEvent.click(screen.getByText("Allowed models"));
  assert.equal(details.open, false);
  assert.match(
    details.querySelector("summary")?.textContent ?? "",
    /Enter a pattern such as anthropic\/claude-\*, inherit, or slider\./u,
  );

  fireEvent.click(screen.getByText("Advanced"));
  const keyInput = await screen.findByLabelText("Requested provider/model");
  fireEvent.change(keyInput, { target: { value: "bad-key" } });
  fireEvent.click(screen.getByRole("button", { name: "Add alias" }));
  screen.getByText("Use provider/model for the requested model key (for example openai/gpt-5).");
  details = screen.getByText("Advanced").closest("details");
  assert.ok(details);
  fireEvent.click(screen.getByText("Advanced"));
  assert.equal(details.open, false);
  assert.match(
    details.querySelector("summary")?.textContent ?? "",
    /Use provider\/model for the requested model key/u,
  );
});

test("Auto-resume interrupted workflows on reopen defaults on and persists false when toggled off (Slice D3)", async () => {
  const { callsTo } = mount({});
  await screen.findByText("security-auditor");

  fireEvent.click(screen.getByText("Advanced"));
  const toggle = await screen.findByRole("switch", {
    name: "Auto-resume interrupted workflows on reopen",
  });
  assert.equal(toggle.getAttribute("aria-checked"), "true");

  fireEvent.click(toggle);
  await waitFor(() => assert.equal(callsTo("settings:setSubagentModels").length, 1));
  assert.deepEqual(callsTo("settings:setSubagentModels")[0]?.[0], {
    autoResumeOnReopen: false,
  });
  assert.equal(callsTo("providers:refreshModelsDev").length, 0);
});
