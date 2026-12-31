import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import type {
  SubagentAgentListingItem,
  SubagentAgentsListResponse,
} from "../../shared/subagent-agents";
import { SubagentAgentsSettings } from "./subagent-agents-settings";

afterEach(cleanup);

const DIGEST_PROJECT = "a".repeat(64);
const DIGEST_SHADOW = "b".repeat(64);
const DIGEST_CHANGED = "c".repeat(64);

const INITIAL_LIST: SubagentAgentsListResponse = {
  enabled: true,
  agents: [
    {
      id: "builtin:scout",
      source: "builtin",
      name: "scout",
      baseRole: "scout",
      description: "Read-only workspace investigator.",
      status: "approved",
      shadowsBuiltin: false,
    },
    {
      id: "user:user:scout.md",
      source: "user",
      name: "scout",
      baseRole: "scout",
      description: "Custom scout instructions.",
      status: "waiting-for-approval",
      shadowsBuiltin: true,
      relativePath: "scout.md",
      digest: DIGEST_SHADOW,
      promptBody: "Always list file paths with line numbers.",
    },
    {
      id: "project:ws-shop:security-reviewer.md",
      source: "project",
      name: "security-reviewer",
      baseRole: "reviewer",
      description: "Audits auth and IPC handlers.",
      status: "waiting-for-approval",
      shadowsBuiltin: false,
      relativePath: "security-reviewer.md",
      workspaceId: "ws-shop",
      workspaceName: "Shop",
      workspaceRoot: "/Users/ada/code/shop",
      digest: DIGEST_PROJECT,
      maxTurns: 5,
      tools: ["read_file", "grep"],
      promptBody: "Check every IPC handler for sender validation.",
    },
    {
      id: "project:ws-shop:changed-agent.md",
      source: "project",
      name: "changed-agent",
      baseRole: "planner",
      description: "Architecture planner.",
      status: "changed",
      shadowsBuiltin: false,
      relativePath: "changed-agent.md",
      workspaceId: "ws-shop",
      workspaceName: "Shop",
      workspaceRoot: "/Users/ada/code/shop",
      digest: DIGEST_CHANGED,
      promptBody: "Draft step-by-step plans.",
    },
    {
      id: "project:ws-shop:broken.md",
      source: "project",
      name: "broken",
      baseRole: "scout",
      description: "",
      status: "invalid",
      shadowsBuiltin: false,
      relativePath: "broken.md",
      workspaceId: "ws-shop",
      workspaceName: "Shop",
      workspaceRoot: "/Users/ada/code/shop",
      error: 'Unknown frontmatter key "systemPrompt".',
    },
  ],
};

function mount(
  initial: SubagentAgentsListResponse,
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
) {
  let current = initial;
  const calls = installBotTestIpc({
    "subagents:agents:list": () => current,
    ...handlers,
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <SubagentAgentsSettings />
    </QueryClientProvider>,
  );
  const callsTo = (channel: string) =>
    calls.filter((call) => call.channel === channel).map((call) => call.args);
  return { callsTo, set: (next: SubagentAgentsListResponse) => void (current = next) };
}

test("renders built-in, user, and project custom agents with status badges and shadow indicator", async () => {
  mount(INITIAL_LIST);
  await screen.findByText("security-reviewer");

  screen.getByText("Built-in roles");
  screen.getByText("User agents");
  screen.getByText("Project agents · Shop");

  screen.getByText("Built-in");
  screen.getByText("Shadows built-in");
  assert.equal(screen.getAllByText("Waiting for approval").length, 2);
  screen.getByText("Changed");
  screen.getByText("Invalid");
  screen.getByText(/Unknown frontmatter key "systemPrompt"/u);
});

test("review dialog displays exact frontmatter, prompt body, and SHA-256 digest and submits exact expectedDigest on approval and supports revocation", async () => {
  let current = INITIAL_LIST;
  const { callsTo } = mount(current, {
    "subagents:agents:approve": (req: unknown) => {
      const payload = req as { relativePath: string };
      current = {
        ...current,
        agents: current.agents.map(
          (item): SubagentAgentListingItem =>
            item.relativePath === payload.relativePath ? { ...item, status: "approved" } : item,
        ),
      };
      return current;
    },
    "subagents:agents:revoke": (req: unknown) => {
      const payload = req as { relativePath: string };
      current = {
        ...current,
        agents: current.agents.map(
          (item): SubagentAgentListingItem =>
            item.relativePath === payload.relativePath
              ? { ...item, status: "waiting-for-approval" }
              : item,
        ),
      };
      return current;
    },
  });

  await screen.findByText("security-reviewer");

  const reviewButtons = screen.getAllByRole("button", { name: "Review & approve" });
  // Second Review & approve button belongs to project security-reviewer.
  fireEvent.click(reviewButtons[1]!);

  const dialog = await screen.findByRole("dialog");
  within(dialog).getByText('Approve "security-reviewer"?');
  within(dialog).getByText(new RegExp(`sha256: ${DIGEST_PROJECT}`, "u"));
  within(dialog).getByText(/Check every IPC handler for sender validation\./u);

  fireEvent.click(within(dialog).getByRole("button", { name: "Approve digest" }));

  await waitFor(() => {
    assert.equal(callsTo("subagents:agents:approve").length, 1);
  });
  assert.deepEqual(callsTo("subagents:agents:approve")[0], [
    {
      source: "project",
      workspaceId: "ws-shop",
      relativePath: "security-reviewer.md",
      expectedDigest: DIGEST_PROJECT,
    },
  ]);

  // After approval, the Revoke button appears and invokes subagents:agents:revoke.
  const revokeButton = await screen.findByRole("button", { name: "Revoke" });
  fireEvent.click(revokeButton);

  await waitFor(() => {
    assert.equal(callsTo("subagents:agents:revoke").length, 1);
  });
  assert.deepEqual(callsTo("subagents:agents:revoke")[0], [
    {
      source: "project",
      workspaceId: "ws-shop",
      relativePath: "security-reviewer.md",
      digest: DIGEST_PROJECT,
    },
  ]);
});
