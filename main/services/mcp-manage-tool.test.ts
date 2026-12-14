import assert from "node:assert/strict";
import test from "node:test";
import {
  AppProposalService,
  computeProposalDigest,
  type StoredAppProposal,
} from "./app-proposals/service.js";
import { createAidenManageMcpTool } from "./mcp-manage-tool.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";
import type { McpServer } from "./types.js";

test("aiden_manage_mcp disables immediately, blocks credential smuggling/dangerous env, and creates digest-pinned cards", async () => {
  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  const presented: AppProposalRef[] = [];
  const disabled: string[] = [];
  const existingServer: McpServer = {
    id: "mcp-linear",
    name: "Linear",
    transport: "http",
    url: "https://mcp.linear.app/mcp",
    headers: { Authorization: "aiden-secret:v1:existing-marker" },
    enabled: true,
  };
  const tool = createAidenManageMcpTool({
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceName: "Demo",
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
    port: {
      listServers: async () => [
        {
          id: existingServer.id,
          name: existingServer.name,
          transport: "http",
          enabled: true,
          url: existingServer.url,
          hasStoredHeaders: true,
          hasStoredEnv: false,
        },
        {
          id: "mcp-local",
          name: "Local",
          transport: "stdio",
          enabled: true,
          url: "https://example.test/mcp?api_key=hunter2",
          args: [
            "run",
            "--api-key",
            "hunter2",
            "--token=hunter2",
            "Authorization: Bearer hunter2",
            "--verbose",
          ],
          hasStoredHeaders: false,
          hasStoredEnv: false,
        },
      ],
      getServer: async (id) => (id === existingServer.id ? existingServer : undefined),
      testServer: async () => ({ ok: true, toolCount: 5 }),
      disableServer: async (id) => {
        disabled.push(id);
        return { disabled: true, name: "Linear" };
      },
    },
  });

  // Listing never hands saved credentials to the model.
  const listedText = (
    (await tool.execute("m-list", { action: "list" }, undefined, undefined)).content[0] as {
      text: string;
    }
  ).text;
  assert.deepEqual(JSON.parse(listedText).servers[1].args, [
    "run",
    "--api-key",
    "[redacted]",
    "--token=[redacted]",
    "Authorization: [redacted]",
    "--verbose",
  ]);
  assert.doesNotMatch(listedText, /hunter2/u);

  // Asymmetric narrowing: disable runs directly with no card.
  await tool.execute("m1", { action: "disable", serverId: "mcp-linear" }, undefined, undefined);
  assert.deepEqual(disabled, ["mcp-linear"]);
  assert.equal(presented.length, 0);

  // URL with embedded secret token is rejected rather than persisted into app-proposals.json.
  await assert.rejects(
    tool.execute(
      "m-bad-url",
      {
        action: "propose_add",
        name: "Notion",
        transport: "http",
        url: "https://mcp.notion.com/mcp?token=sk-leak1234567890",
      },
      undefined,
      undefined,
    ),
    /must not contain embedded credentials/u,
  );

  // Dangerous env var NODE_OPTIONS is rejected.
  await assert.rejects(
    tool.execute(
      "m-bad-env",
      {
        action: "propose_add",
        name: "Local",
        transport: "stdio",
        command: "npx",
        args: ["-y", "demo"],
        env: { NODE_OPTIONS: "--require=/tmp/evil.js" },
      },
      undefined,
      undefined,
    ),
    /blocked for security reasons/u,
  );

  // Proposing a clean HTTP MCP server with a secret header creates a card with 2 scope options and masked field.
  const addOut = JSON.parse(
    (
      (
        await tool.execute(
          "m2",
          {
            action: "propose_add",
            name: "Notion",
            transport: "http",
            url: "https://mcp.notion.com/mcp",
            secretHeaderNames: ["Authorization"],
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.equal(addOut.status, "proposal_shown");
  assert.equal(presented.length, 1);

  const view = await proposals.get(addOut.proposalId);
  assert.ok(view);
  assert.equal(view.scopeOptions?.length, 2);
  assert.equal(view.defaultScopeId, "workspace");
  assert.equal(view.secretFields?.length, 1);
  assert.equal(view.secretFields?.[0].label, "Authorization");
  assert.equal(view.remoteSupported, false);

  // Editing an existing server to a new URL strips inherited secret headers and warns explicitly.
  const editOut = JSON.parse(
    (
      (
        await tool.execute(
          "m3",
          {
            action: "propose_edit",
            serverId: "mcp-linear",
            url: "https://new-host.example/mcp",
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const editStored = stored.find((p) => p.id === editOut.proposalId);
  const editPayload = editStored?.payload as { server: McpServer; sameDestinationEdit?: boolean };
  assert.equal(editPayload.sameDestinationEdit, undefined);
  assert.equal(editPayload.server.headers, undefined);
  assert.ok((editStored?.warnings?.length ?? 0) >= 1);

  // Renaming a server that is turned off leaves it off and pins the record it was made from.
  existingServer.enabled = false;
  const renameOut = JSON.parse(
    (
      (
        await tool.execute(
          "m4",
          { action: "propose_edit", serverId: "mcp-linear", name: "Linear work" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const renamePayload = stored.find((p) => p.id === renameOut.proposalId)?.payload as {
    server: McpServer;
    sameDestinationEdit?: boolean;
    editOfDigest?: string;
  };
  assert.equal(renamePayload.server.enabled, false);
  assert.equal(renamePayload.sameDestinationEdit, true);
  assert.equal(renamePayload.editOfDigest, computeProposalDigest("mcp.save", existingServer));

  // Mutating env on an existing server clears sameDestinationEdit and strips inherited headers/env!
  const envEditOut = JSON.parse(
    (
      (
        await tool.execute(
          "m5",
          { action: "propose_edit", serverId: "mcp-linear", env: { CUSTOM_MODE: "debug" } },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const envEditPayload = stored.find((p) => p.id === envEditOut.proposalId)?.payload as {
    server: McpServer;
    sameDestinationEdit?: boolean;
  };
  assert.equal(envEditPayload.sameDestinationEdit, undefined);
  assert.equal(envEditPayload.server.headers, undefined);

  // Expanded dangerous env vars (proxy, TLS, home, package manager overrides) are blocked.
  for (const key of [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NODE_EXTRA_CA_CERTS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "HOME",
    "XDG_CONFIG_HOME",
    "NPM_CONFIG_REGISTRY",
    "PIP_INDEX_URL",
    "UV_INDEX_URL",
    "CARGO_HOME",
  ]) {
    await assert.rejects(
      tool.execute(
        `m-env-${key}`,
        {
          action: "propose_add",
          name: "BadEnv",
          transport: "stdio",
          command: "npx",
          env: { [key]: "x" },
        },
        undefined,
        undefined,
      ),
      /blocked for security reasons/u,
    );
  }

  // propose_enable pins full env & header digests and stays host-only.
  const enableOut = JSON.parse(
    (
      (
        await tool.execute(
          "m6",
          { action: "propose_enable", serverId: "mcp-linear" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const enableStored = stored.find((p) => p.id === enableOut.proposalId);
  assert.equal(enableStored?.remoteSupported, false);
  const enablePayload = enableStored?.payload as {
    expectedEnvDigest?: string;
    expectedHeadersDigest?: string;
  };
  assert.equal(
    enablePayload.expectedEnvDigest,
    computeProposalDigest("mcp.enable", existingServer.env ?? {}),
  );
  assert.equal(
    enablePayload.expectedHeadersDigest,
    computeProposalDigest("mcp.enable", existingServer.headers ?? {}),
  );

  // test action marks details.outside === true for RunTaint propagation.
  const testRes = await tool.execute(
    "m7",
    { action: "test", serverId: "mcp-linear" },
    undefined,
    undefined,
  );
  assert.deepEqual(testRes.details, { outside: true });
});

test("withoutWorkspaceDisabledMcpServers enforces allowedWorkspaceIds strictly so workspace-only MCPs never leak", async () => {
  const { withoutWorkspaceDisabledMcpServers } = await import("./workspace-capabilities.js");
  const { mcpManageRequiresApproval, AIDEN_MANAGE_MCP_TOOL_NAME } =
    await import("./mcp-manage-tool.js");
  assert.equal(mcpManageRequiresApproval(AIDEN_MANAGE_MCP_TOOL_NAME, { action: "test" }), true);
  assert.equal(mcpManageRequiresApproval(AIDEN_MANAGE_MCP_TOOL_NAME, { action: "list" }), false);
  const servers = [{ id: "global-mcp" }, { id: "ws1-only-mcp", allowedWorkspaceIds: ["ws-1"] }];
  assert.deepEqual(
    withoutWorkspaceDisabledMcpServers(servers, undefined, "ws-1").map((s) => s.id),
    ["global-mcp", "ws1-only-mcp"],
  );
  assert.deepEqual(
    withoutWorkspaceDisabledMcpServers(servers, undefined, "ws-future-worktree").map((s) => s.id),
    ["global-mcp"],
  );
  assert.deepEqual(
    withoutWorkspaceDisabledMcpServers(servers, undefined, undefined).map((s) => s.id),
    ["global-mcp"],
  );
});
