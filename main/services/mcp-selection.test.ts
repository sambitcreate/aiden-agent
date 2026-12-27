import assert from "node:assert/strict";
import test from "node:test";
import { selectedMcpServers } from "./mcp-selection.js";
import type { McpServer } from "./types.js";

const configured: McpServer[] = [
  { id: "gmail", name: "Gmail", transport: "http", url: "https://example.test", enabled: true },
  {
    id: "notion",
    name: "Notion",
    transport: "http",
    url: "https://example.test",
    enabled: false,
  },
];

test("exact scheduled MCP scope never inherits later enabled servers", () => {
  assert.deepEqual(
    selectedMcpServers(configured, ["gmail"]).map((server) => server.id),
    ["gmail"],
  );
  assert.deepEqual(
    selectedMcpServers(
      [...configured, { ...configured[0]!, id: "slack", name: "Slack" }],
      ["gmail"],
    ).map((server) => server.id),
    ["gmail"],
  );
  assert.deepEqual(selectedMcpServers(configured, []), []);
});

test("legacy all-server access stays enabled-only and exact access fails closed", () => {
  assert.deepEqual(
    selectedMcpServers(configured, undefined).map((server) => server.id),
    ["gmail"],
  );
  assert.throws(() => selectedMcpServers(configured, ["notion"]), /disabled/iu);
  assert.throws(() => selectedMcpServers(configured, ["missing"]), /no longer exists/iu);
});

test("an approved schedule naming a server switched off for the model fails instead of running without it", () => {
  const hidden = [
    ...configured,
    { ...configured[0]!, id: "drive", name: "Drive", exposure: "hidden" as const },
  ];
  assert.throws(
    () => selectedMcpServers(hidden, ["gmail", "drive"]),
    /"Drive" is off for the model/u,
  );
  // A server that only hides some tools still runs.
  assert.deepEqual(
    selectedMcpServers([{ ...configured[0]!, hiddenTools: ["send"] }], ["gmail"]).map(
      ({ id }) => id,
    ),
    ["gmail"],
  );
});

test("exact selection enforces allowedWorkspaceIds and rejects no-workspace use of workspace-only servers", () => {
  const servers: McpServer[] = [
    ...configured,
    {
      id: "ws-only",
      name: "Project DB",
      transport: "http",
      url: "https://example.test/db",
      enabled: true,
      allowedWorkspaceIds: ["ws-1"],
    },
  ];
  // Global / MCP-only scheduled tasks have no workspaceId and must fail closed on workspace-only servers.
  assert.throws(
    () => selectedMcpServers(servers, ["ws-only"]),
    /restricted to a specific workspace/u,
  );
  assert.throws(
    () => selectedMcpServers(servers, ["gmail", "ws-only"], { workspaceId: undefined }),
    /restricted to a specific workspace/u,
  );
  // A different workspace also fails closed.
  assert.throws(
    () => selectedMcpServers(servers, ["ws-only"], { workspaceId: "ws-2" }),
    /restricted to a specific workspace/u,
  );
  // The owning workspace is permitted, and global servers stay allowed with or without a workspace.
  assert.deepEqual(
    selectedMcpServers(servers, ["gmail", "ws-only"], { workspaceId: "ws-1" }).map((s) => s.id),
    ["gmail", "ws-only"],
  );
  assert.deepEqual(
    selectedMcpServers(servers, ["gmail"]).map((s) => s.id),
    ["gmail"],
  );
});
