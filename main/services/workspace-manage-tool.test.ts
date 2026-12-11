import assert from "node:assert/strict";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import { createAidenManageWorkspacesTool } from "./workspace-manage-tool.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";

test("aiden_manage_workspaces blocks system roots/subpaths, enforces privilege ceiling, and warns on dirty worktree removal", async () => {
  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  const presented: AppProposalRef[] = [];
  const disabled: Array<{ wsId: string; kind: string; targetId: string }> = [];

  const tool = createAidenManageWorkspacesTool({
    chatId: "chat-1",
    currentWorkspaceId: "ws-main",
    callerPrivilege: "ask",
    port: {
      listWorkspaces: async () => [
        {
          id: "ws-main",
          name: "Main",
          folderPath: "/Users/dev/project",
          permission: "ask",
          isManagedWorktree: false,
          disabledMcpServerIds: [],
          disabledSkills: [],
        },
        {
          id: "ws-wt",
          name: "Feature WT",
          folderPath: "/Users/dev/worktrees/feat",
          permission: "ask",
          isManagedWorktree: true,
          worktreeBranch: "feat/demo",
          disabledMcpServerIds: [],
          disabledSkills: [],
        },
      ],
      getWorkspace: async (id) =>
        id === "ws-wt"
          ? {
              id: "ws-wt",
              name: "Feature WT",
              folderPath: "/Users/dev/worktrees/feat",
              permission: "ask",
              isManagedWorktree: true,
              worktreeBranch: "feat/demo",
              disabledMcpServerIds: [],
              disabledSkills: [],
            }
          : id === "ws-full"
            ? {
                id: "ws-full",
                name: "Full Priv",
                folderPath: "/Users/dev/full",
                permission: "full",
                isManagedWorktree: false,
                disabledMcpServerIds: [],
                disabledSkills: [],
              }
            : id === "ws-main"
              ? {
                  id: "ws-main",
                  name: "Main",
                  folderPath: "/Users/dev/project",
                  permission: "ask",
                  isManagedWorktree: false,
                  disabledMcpServerIds: [],
                  disabledSkills: [],
                }
              : undefined,
      switchWorkspace: async () => ({ status: "opened" }),
      listWorktrees: async () => [{ path: "/Users/dev/project", branch: "main", isMain: true }],
      inspectManagedWorktreeSafety: async () => ({
        dirty: true,
        uncommittedCount: 2,
        unpushedCommits: 3,
      }),
      disableWorkspaceCapability: async (wsId, kind, targetId) => {
        disabled.push({ wsId, kind, targetId });
        return { disabled: true, workspaceId: wsId, targetId };
      },
    },
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
  });

  // Narrowing (disable MCP) runs directly within privilege ceiling, refused on higher-privilege workspace.
  await tool.execute(
    "w1",
    { action: "disable_workspace_mcp", targetId: "mcp-linear" },
    undefined,
    undefined,
  );
  assert.equal(disabled.length, 1);
  assert.equal(presented.length, 0);

  await assert.rejects(
    tool.execute(
      "w1b",
      { action: "disable_workspace_mcp", workspaceId: "ws-full", targetId: "mcp-linear" },
      undefined,
      undefined,
    ),
    /higher permissions/u,
  );

  // Sensitive system roots with trailing slashes or subdirs are rejected.
  await assert.rejects(
    tool.execute("w2", { action: "propose_add_folder", folderPath: "/etc/" }, undefined, undefined),
    /Protected directory/u,
  );
  await assert.rejects(
    tool.execute(
      "w2b",
      { action: "propose_add_folder", folderPath: "/private/etc/ssh" },
      undefined,
      undefined,
    ),
    /Protected directory/u,
  );

  // Managed worktree removal card surfaces dirty & unpushed commit warnings and stays desktop-only.
  const rmOut = JSON.parse(
    (
      (
        await tool.execute(
          "w3",
          { action: "propose_worktree_remove", workspaceId: "ws-wt" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const view = await proposals.get(rmOut.proposalId);
  assert.equal(view?.kind, "workspace.worktree_remove");
  assert.equal(view?.remoteSupported, false);
  assert.equal(view?.warnings?.length, 2);
});
