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

  // Higher-privilege workspaces are filtered from list and refused on switch/propose_remove/worktree_create/enable.
  await assert.rejects(
    tool.execute("w4", { action: "switch", workspaceId: "ws-full" }, undefined, undefined),
    /higher permissions/u,
  );
  await assert.rejects(
    tool.execute("w5", { action: "propose_remove", workspaceId: "ws-full" }, undefined, undefined),
    /higher permissions/u,
  );
  await assert.rejects(
    tool.execute(
      "w6",
      { action: "propose_worktree_create", workspaceId: "ws-full" },
      undefined,
      undefined,
    ),
    /higher permissions/u,
  );
  await assert.rejects(
    tool.execute(
      "w7",
      { action: "propose_enable_workspace_mcp", workspaceId: "ws-full", targetId: "mcp-1" },
      undefined,
      undefined,
    ),
    /higher permissions/u,
  );

  // Hardened path denylist blocks ~/.aiden, credential dirs, Linux system roots, and ancestors of userData/~/.ssh.
  const os = await import("node:os");
  const path = await import("node:path");
  const { assertSafeWorkspaceFolderPath } = await import("./workspace-manage-tool.js");
  for (const blocked of [
    "/proc",
    "/sys/kernel",
    os.homedir(),
    path.join(os.homedir(), ".aiden"),
    path.join(os.homedir(), ".kube"),
    path.join(os.homedir(), ".docker"),
    path.join(os.homedir(), "Library"),
  ]) {
    assert.throws(() => assertSafeWorkspaceFolderPath(blocked), /Protected directory/u, blocked);
  }
  assert.throws(
    () => assertSafeWorkspaceFolderPath("/opt/aiden-parent", ["/opt/aiden-parent/userData"]),
    /Protected directory/u,
  );

  // propose_add_folder never calls realpath (no unapproved realpath oracle) and keeps remove/worktree_create host-only.
  let realpathCalled = false;
  const oracleTool = createAidenManageWorkspacesTool({
    chatId: "chat-1",
    currentWorkspaceId: "ws-main",
    callerPrivilege: "ask",
    port: {
      listWorkspaces: async () => [],
      getWorkspace: async (id) =>
        id === "ws-main"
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
      resolveCanonicalFolder: async (p) => {
        realpathCalled = true;
        return p;
      },
      switchWorkspace: async () => ({ status: "opened" }),
      listWorktrees: async () => [],
      inspectManagedWorktreeSafety: async () => undefined,
      disableWorkspaceCapability: async () => ({
        disabled: true,
        workspaceId: "ws-main",
        targetId: "x",
      }),
    },
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
  });
  const addRes = JSON.parse(
    (
      (
        await oracleTool.execute(
          "w8",
          { action: "propose_add_folder", folderPath: "/opt/safe-project-dir" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.equal(realpathCalled, false);
  assert.equal("folderPath" in addRes, false);

  const rmRegular = JSON.parse(
    (
      (
        await oracleTool.execute(
          "w9",
          { action: "propose_remove", workspaceId: "ws-main" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.equal((await proposals.get(rmRegular.proposalId))?.remoteSupported, false);
});
