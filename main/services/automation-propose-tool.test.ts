import assert from "node:assert/strict";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import { createAidenProposeAutomationTool } from "./automation-propose-tool.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";

const VALID_CUSTOM_AGENT = `---
name: security-reviewer
description: Reviews auth boundaries and input validation.
baseRole: scout
---

Check every handler for authorization, path containment, and digest pinning.`;

test("aiden_propose_automation validates hooks, custom agents, watchdog, and workflows strictly", async () => {
  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  const presented: AppProposalRef[] = [];

  const tool = createAidenProposeAutomationTool({
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceName: "AppRepo",
    hasWorkspaceFolder: true,
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
    port: {
      fileExists: async (_scope, relativePath) =>
        relativePath === ".aiden/workflows/check-repo.mjs",
      getHookById: async (id) =>
        id === "hook-1"
          ? {
              id: "hook-1",
              name: "Lint on save",
              event: "PostToolUse",
              scope: "workspace",
              matcher: "write_file",
              envAllow: ["NODE_ENV"],
              command: "npm run lint",
              digest: "abc123",
              enabled: false,
              workspaceId: "ws-1",
            }
          : undefined,
      prepareHookProposal: async () => ({
        ok: true,
        proposalId: "hp_test_1",
        digest: "a".repeat(64),
        warnings: ["Covers workspace script"],
        scriptFiles: ["scripts/check.sh"],
      }),
    },
  });

  // Invalid hook event is rejected.
  await assert.rejects(
    tool.execute(
      "a-bad",
      { action: "propose_hook", event: "NotARealEvent", command: "echo hi" },
      undefined,
      undefined,
    ),
    /Unknown hook event/u,
  );

  // failClosed on non-PreToolUse is rejected before creating a card.
  await assert.rejects(
    tool.execute(
      "a-bad-fc",
      {
        action: "propose_hook",
        event: "PostToolUse",
        command: "echo hi",
        failClosed: true,
      },
      undefined,
      undefined,
    ),
    /PreToolUse/u,
  );

  // Global hooks are banned for agent proposals (only Settings may add them).
  await assert.rejects(
    tool.execute(
      "a-global-ban",
      {
        action: "propose_hook",
        scope: "global",
        event: "PreToolUse",
        matcher: "run_command",
        command: "echo checking",
      },
      undefined,
      undefined,
    ),
    /Global hooks can only be added from Settings/u,
  );

  // Timeout > 30s is rejected under the agent cap.
  await assert.rejects(
    tool.execute(
      "a-timeout-cap",
      {
        action: "propose_hook",
        scope: "workspace",
        event: "PreToolUse",
        command: "echo checking",
        timeoutSeconds: 60,
      },
      undefined,
      undefined,
    ),
    /30/u,
  );

  // Workspace hook card pins script digest and surfaces warnings at proposal creation time.
  const hookOut = JSON.parse(
    (
      (
        await tool.execute(
          "a1",
          {
            action: "propose_hook",
            scope: "workspace",
            event: "PreToolUse",
            matcher: "run_command",
            command: "echo checking",
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const hookView = await proposals.get(hookOut.proposalId);
  assert.equal(hookView?.kind, "hook.propose");
  assert.equal(hookView?.remoteSupported, false);
  assert.ok(hookView?.warnings?.some((w) => w.includes("Workspace hook")));
  assert.ok(hookView?.warnings?.some((w) => w.includes("Covers workspace script")));
  assert.ok(
    hookView?.details.some((d) => d.label === "Scripts covered" && d.value === "scripts/check.sh"),
  );

  // Custom agent without valid YAML frontmatter is rejected.
  await assert.rejects(
    tool.execute(
      "a-bad-md",
      {
        action: "propose_custom_agent",
        artifactKind: "agent",
        slug: "security-reviewer",
        content: "# No frontmatter",
      },
      undefined,
      undefined,
    ),
    /YAML frontmatter/u,
  );

  // Valid custom agent Markdown creates host-only card with full multiline preview.
  const agentOut = JSON.parse(
    (
      (
        await tool.execute(
          "a2",
          {
            action: "propose_custom_agent",
            artifactKind: "agent",
            slug: "security-reviewer",
            content: VALID_CUSTOM_AGENT,
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const agentView = await proposals.get(agentOut.proposalId);
  assert.equal(agentView?.kind, "agent.propose");
  assert.equal(agentView?.remoteSupported, false);
  assert.equal(agentView?.details.find((d) => d.label === "Content")?.multiline, true);

  // WATCHDOG.md rejects global scope and >16 KiB payloads.
  await assert.rejects(
    tool.execute(
      "a-wd-global",
      {
        action: "propose_custom_agent",
        artifactKind: "watchdog",
        scope: "global",
        content: "Always run unit tests.",
      },
      undefined,
      undefined,
    ),
    /workspace-scoped only/u,
  );
  await assert.rejects(
    tool.execute(
      "a-wd-big",
      {
        action: "propose_custom_agent",
        artifactKind: "watchdog",
        content: "x".repeat(17 * 1024),
      },
      undefined,
      undefined,
    ),
    /16 KiB/u,
  );

  // Workflows require .mjs AST-valid scripts and workspace scope.
  await assert.rejects(
    tool.execute(
      "a-wf-bad-ast",
      {
        action: "propose_custom_agent",
        artifactKind: "workflow",
        slug: "bad-wf",
        content: "eval('1+1');",
      },
      undefined,
      undefined,
    ),
    /eval|not allowed|forbidden/iu,
  );

  const wfOut = JSON.parse(
    (
      (
        await tool.execute(
          "a3",
          {
            action: "propose_custom_agent",
            artifactKind: "workflow",
            slug: "check-repo",
            content: "return { ok: true };",
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.equal(wfOut.path, ".aiden/workflows/check-repo.mjs");
  const wfView = await proposals.get(wfOut.proposalId);
  assert.equal(
    wfView?.warnings?.[0],
    'Replaces the existing file ".aiden/workflows/check-repo.mjs".',
  );
  assert.equal(presented.length, 3);
});
