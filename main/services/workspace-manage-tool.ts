// Wave 3.2: On-demand Workspace & Git Worktree management tool (`aiden_manage_workspaces`).
//
// Asymmetric risk gating:
// - `list`, `worktree_list`, `switch`, and narrowing (`disable_workspace_mcp`, `disable_workspace_skill`)
//   run directly within the caller's workspace privilege ceiling.
// - Adding a folder workspace (always starting in `ask` permission, blocking sensitive/system paths
//   and symlinks), removing a workspace record, creating/removing a managed git worktree, and
//   re-enabling a workspace MCP/skill raise a digest-pinned 1-click approval card (`AppProposalCard`).

import * as os from "node:os";
import * as path from "node:path";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import { isTargetPrivilegeAllowed, type ChatWorkspacePrivilege } from "./chat-manage-tool.js";
import type {
  AppProposalDetailRow,
  AppProposalRef,
  AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import type { CreateAppProposalInput } from "./app-proposals/service.js";

export const AIDEN_MANAGE_WORKSPACES_TOOL_NAME = "aiden_manage_workspaces";

export interface WorkspaceSummaryItem {
  id: string;
  name: string;
  folderPath?: string;
  permission: "full" | "ask" | "none";
  isManagedWorktree: boolean;
  worktreeBranch?: string;
  disabledMcpServerIds: string[];
  disabledSkills: string[];
}

export interface WorktreeListItem {
  path: string;
  branch?: string;
  head?: string;
  isMain?: boolean;
}

export interface WorktreeSafetyStatus {
  dirty: boolean;
  uncommittedCount: number;
  unpushedCommits: number;
  checkFailed?: boolean;
}

export interface WorkspaceManagePort {
  listWorkspaces(): Promise<WorkspaceSummaryItem[]>;
  getWorkspace(id: string): Promise<WorkspaceSummaryItem | undefined>;
  resolveCanonicalFolder?(folderPath: string): Promise<string>;
  switchWorkspace(
    id: string,
    signal?: AbortSignal,
  ): Promise<{ status: "opened" | "blocked" | "unavailable" }>;
  listWorktrees(workspaceId: string, signal?: AbortSignal): Promise<WorktreeListItem[]>;
  inspectManagedWorktreeSafety(
    workspaceId: string,
    signal?: AbortSignal,
  ): Promise<WorktreeSafetyStatus | undefined>;
  disableWorkspaceCapability(
    workspaceId: string,
    kind: "mcp" | "skill",
    targetId: string,
  ): Promise<{ disabled: boolean; workspaceId: string; targetId: string }>;
}

const CASE_INSENSITIVE_FS = process.platform === "darwin" || process.platform === "win32";

function normPath(raw: string): string {
  const n = path.normalize(raw).replace(/[/\\]+$/u, "") || path.sep;
  return CASE_INSENSITIVE_FS ? n.toLowerCase() : n;
}

function isSameOrChildPath(candidate: string, root: string): boolean {
  const c = normPath(candidate);
  const r = normPath(root);
  if (r === path.sep) return c === path.sep;
  return c === r || c.startsWith(`${r}${path.sep}`);
}

const SENSITIVE_SYSTEM_PREFIXES = [
  "/etc",
  "/private/etc",
  "/usr",
  "/bin",
  "/sbin",
  "/var",
  "/private/var",
  "/System",
  "/Library",
  "/Applications",
  "/proc",
  "/sys",
  "/dev",
  "/boot",
  "/root",
  "/run",
  "/lib",
  "/lib64",
  "/private/tmp",
];

const BLOCKED_EXACT_ROOTS = new Set(
  ["/", "/Users", "/home", "/Volumes", "/tmp", "/private"].map((p) => normPath(p)),
);

const SENSITIVE_HOME_SUBDIRS = [
  ".aiden",
  ".ssh",
  ".aws",
  ".gnupg",
  ".kube",
  ".docker",
  ".config",
  ".npm",
  ".azure",
  ".gcloud",
  ".gcp",
  ".claude",
  ".codex",
  ".cursor",
  ".gemini",
  ".local",
  ".password-store",
  "Library",
];

/** Validates that a workspace folder path is absolute, non-system, non-secret, not Aiden config/userData, and not an ancestor of protected roots. */
export function assertSafeWorkspaceFolderPath(
  rawPath: string,
  extraBlockedRoots: readonly string[] = [],
): { normalized: string; warnings: string[] } {
  const trimmed = rawPath.trim();
  if (!trimmed || trimmed.includes("\0")) {
    throw new Error("Provide a valid absolute folder path.");
  }
  if (!path.isAbsolute(trimmed)) {
    throw new Error("Workspace folder path must be an absolute path.");
  }
  const normalized = path.normalize(trimmed).replace(/[/\\]+$/u, "") || path.sep;
  if (BLOCKED_EXACT_ROOTS.has(normPath(normalized))) {
    throw new Error(`Protected directory "${normalized}" cannot be added as a workspace.`);
  }
  const home = os.homedir();
  const homeProtectedSubdirs = home
    ? SENSITIVE_HOME_SUBDIRS.map((sub) => path.join(home, sub))
    : [];
  const blockedPrefixes = [
    ...SENSITIVE_SYSTEM_PREFIXES,
    ...homeProtectedSubdirs,
    ...extraBlockedRoots,
  ];
  for (const blocked of blockedPrefixes) {
    if (isSameOrChildPath(normalized, blocked)) {
      throw new Error(`Protected directory "${normalized}" cannot be added as a workspace.`);
    }
  }
  // Block ancestors of Aiden userData, ~/.aiden, and ~/.ssh (which also blocks adding the entire home directory).
  const ancestorProtectedRoots = [
    ...(home ? [path.join(home, ".ssh"), path.join(home, ".aiden")] : []),
    ...extraBlockedRoots,
  ];
  for (const root of ancestorProtectedRoots) {
    if (isSameOrChildPath(root, normalized)) {
      throw new Error(
        `Protected directory "${normalized}" contains sensitive credentials or Aiden data and cannot be added as a workspace.`,
      );
    }
  }
  return { normalized, warnings: [] };
}

function assertSafeGitRef(raw: string, label: string): string {
  const trimmed = raw.trim();
  if (
    !trimmed ||
    trimmed.startsWith("-") ||
    trimmed.startsWith("/") ||
    trimmed.endsWith("/") ||
    trimmed.endsWith(".") ||
    trimmed.endsWith(".lock") ||
    trimmed.includes("..") ||
    trimmed.includes("@{") ||
    trimmed.includes("//") ||
    trimmed.includes("\0") ||
    !/^[a-zA-Z0-9._/-]{1,160}$/u.test(trimmed)
  ) {
    throw new Error(`Invalid git ${label}: "${raw}".`);
  }
  return trimmed;
}

const MANAGE_WORKSPACES_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("list"),
      Type.Literal("switch"),
      Type.Literal("worktree_list"),
      Type.Literal("disable_workspace_mcp"),
      Type.Literal("disable_workspace_skill"),
      Type.Literal("propose_add_folder"),
      Type.Literal("propose_remove"),
      Type.Literal("propose_worktree_create"),
      Type.Literal("propose_worktree_remove"),
      Type.Literal("propose_enable_workspace_mcp"),
      Type.Literal("propose_enable_workspace_skill"),
    ]),
    workspaceId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
    folderPath: Type.Optional(Type.String({ minLength: 1, maxLength: 1024 })),
    name: Type.Optional(Type.String({ minLength: 1, maxLength: 120 })),
    branch: Type.Optional(Type.String({ minLength: 1, maxLength: 160 })),
    baseRef: Type.Optional(Type.String({ minLength: 1, maxLength: 160 })),
    targetId: Type.Optional(Type.String({ minLength: 1, maxLength: 200 })),
  },
  { additionalProperties: false },
);

function jsonResult(value: unknown) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: null,
  };
}

export function createAidenManageWorkspacesTool(options: {
  chatId: string;
  currentWorkspaceId?: string;
  callerPrivilege?: ChatWorkspacePrivilege;
  blockedFolderRoots?: readonly string[];
  port: WorkspaceManagePort;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}): AgentTool {
  const callerPrivilege: ChatWorkspacePrivilege = options.callerPrivilege ?? "ask";

  async function requireAllowedWorkspace(wsId: string): Promise<WorkspaceSummaryItem> {
    const ws = await options.port.getWorkspace(wsId);
    if (!ws) throw new Error(`Workspace "${wsId}" was not found.`);
    if (!isTargetPrivilegeAllowed(callerPrivilege, ws.permission)) {
      throw new Error(
        `Workspace "${ws.name}" has higher permissions than this chat and cannot be accessed here.`,
      );
    }
    return ws;
  }

  const tool: AgentTool = {
    name: AIDEN_MANAGE_WORKSPACES_TOOL_NAME,
    label: "Manage workspaces & worktrees",
    description:
      "List workspaces/git worktrees, switch workspaces, disable an MCP or skill in a workspace immediately, or propose adding a folder workspace (starts in Ask permission), removing a workspace record, creating/removing a managed git worktree, or re-enabling a workspace MCP/skill via a 1-click card.",
    parameters: MANAGE_WORKSPACES_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Workspace management request was cancelled.");
      const args = rawArgs as {
        action: string;
        workspaceId?: string;
        folderPath?: string;
        name?: string;
        branch?: string;
        baseRef?: string;
        targetId?: string;
      };

      const targetWsId = args.workspaceId ?? options.currentWorkspaceId;

      switch (args.action) {
        case "list": {
          const all = await options.port.listWorkspaces();
          const filtered = all.filter((ws) =>
            isTargetPrivilegeAllowed(callerPrivilege, ws.permission),
          );
          return jsonResult({ workspaces: filtered });
        }
        case "switch": {
          if (!args.workspaceId) throw new Error("Provide workspaceId to switch to.");
          const existing = await requireAllowedWorkspace(args.workspaceId);
          return jsonResult({
            workspaceId: existing.id,
            name: existing.name,
            ...(await options.port.switchWorkspace(existing.id, signal)),
          });
        }
        case "worktree_list": {
          if (!targetWsId) throw new Error("No active workspace to list git worktrees for.");
          await requireAllowedWorkspace(targetWsId);
          const worktrees = await options.port.listWorktrees(targetWsId, signal);
          return jsonResult({ workspaceId: targetWsId, worktrees });
        }
        case "disable_workspace_mcp":
        case "disable_workspace_skill": {
          if (!targetWsId) throw new Error("Provide workspaceId or run inside a workspace.");
          if (!args.targetId) throw new Error("Provide targetId (MCP server ID or skill name).");
          await requireAllowedWorkspace(targetWsId);
          const kind = args.action === "disable_workspace_mcp" ? "mcp" : "skill";
          return jsonResult(
            await options.port.disableWorkspaceCapability(targetWsId, kind, args.targetId),
          );
        }
        case "propose_add_folder": {
          if (!args.folderPath) throw new Error("Provide an absolute folderPath to add.");
          options.canPresent?.();
          // Validate lexically only before approval so this tool never acts as a realpath/existence oracle.
          // Canonical realpath validation runs inside the host commit handler after explicit approval.
          const checked = assertSafeWorkspaceFolderPath(
            args.folderPath,
            options.blockedFolderRoots,
          );
          const label = args.name?.trim() || path.basename(checked.normalized) || "Workspace";
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.currentWorkspaceId,
            kind: "workspace.add",
            title: `Add Workspace: ${label}`,
            summary: `Register folder as a workspace starting in Ask First permission.`,
            details: [
              { label: "Name", value: label },
              { label: "Folder", value: checked.normalized, monospace: true },
              { label: "Permission", value: "Ask first (safest default)" },
            ],
            warnings: checked.warnings,
            payload: { folderPath: checked.normalized, name: label },
            approveLabel: "Add Workspace",
            remoteSupported: false,
          });
          options.present(ref);
          return jsonResult({
            status: "proposal_shown",
            proposalId: view.id,
          });
        }
        case "propose_remove": {
          if (!args.workspaceId) throw new Error("Provide workspaceId to remove.");
          options.canPresent?.();
          if (args.workspaceId === "default") {
            throw new Error("The default workspace cannot be removed.");
          }
          const existing = await requireAllowedWorkspace(args.workspaceId);
          if (existing.isManagedWorktree) {
            throw new Error(
              `"${existing.name}" is an Aiden-managed git worktree. Use action "propose_worktree_remove" instead.`,
            );
          }
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.currentWorkspaceId,
            kind: "workspace.remove",
            title: `Remove Workspace: ${existing.name}`,
            summary: `Remove "${existing.name}" from Aiden. Your files on disk are not deleted.`,
            details: [
              { label: "Workspace", value: existing.name },
              ...(existing.folderPath
                ? [{ label: "Folder", value: existing.folderPath, monospace: true }]
                : []),
            ],
            payload: { workspaceId: existing.id },
            approveLabel: "Remove Workspace",
            remoteSupported: false,
          });
          options.present(ref);
          return jsonResult({
            status: "proposal_shown",
            proposalId: view.id,
            workspaceId: existing.id,
          });
        }
        case "propose_worktree_create": {
          if (!targetWsId) throw new Error("Provide workspaceId or run inside a git workspace.");
          options.canPresent?.();
          const existing = await requireAllowedWorkspace(targetWsId);
          if (!existing.folderPath) {
            throw new Error("Worktrees can only be created from a folder-backed git workspace.");
          }
          const branch = args.branch ? assertSafeGitRef(args.branch, "branch") : undefined;
          const baseRef = args.baseRef ? assertSafeGitRef(args.baseRef, "baseRef") : undefined;
          const details: AppProposalDetailRow[] = [
            { label: "Source workspace", value: existing.name },
            { label: "Branch", value: branch ?? "(auto-generated)", monospace: true },
            ...(baseRef ? [{ label: "Base ref", value: baseRef, monospace: true }] : []),
          ];
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.currentWorkspaceId,
            kind: "workspace.worktree_create",
            title: branch ? `Create Worktree: ${branch}` : `Create Worktree from ${existing.name}`,
            summary: `Provision an isolated git worktree workspace from "${existing.name}".`,
            details,
            payload: {
              sourceWorkspaceId: existing.id,
              ...(branch ? { branch } : {}),
              ...(baseRef ? { baseRef } : {}),
              ...(args.name?.trim() ? { name: args.name.trim() } : {}),
            },
            approveLabel: "Create Worktree",
            remoteSupported: false,
          });
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }
        case "propose_worktree_remove": {
          if (!args.workspaceId)
            throw new Error("Provide the managed worktree workspaceId to remove.");
          options.canPresent?.();
          const existing = await requireAllowedWorkspace(args.workspaceId);
          if (!existing.isManagedWorktree) {
            throw new Error(
              `"${existing.name}" is not an Aiden-managed worktree. Use propose_remove to unlink a regular workspace.`,
            );
          }
          const safety = await options.port.inspectManagedWorktreeSafety(existing.id, signal);
          if (signal?.aborted) throw new Error("Workspace management request was cancelled.");
          const warnings: string[] = [];
          if (!safety || safety.checkFailed) {
            warnings.push(
              "Could not verify uncommitted changes or unpushed commits; inspect this worktree before removing.",
            );
          } else {
            if (safety.dirty) {
              warnings.push(`This worktree has ${safety.uncommittedCount} uncommitted change(s).`);
            }
            if (safety.unpushedCommits > 0) {
              warnings.push(
                `Branch has ${safety.unpushedCommits} unpushed commit(s) that may not be merged yet.`,
              );
            }
          }
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.currentWorkspaceId,
            kind: "workspace.worktree_remove",
            title: `Remove Worktree: ${existing.name}`,
            summary: `Delete Aiden-managed worktree "${existing.name}" and clean up its checkout.`,
            details: [
              { label: "Worktree", value: existing.name },
              ...(existing.worktreeBranch
                ? [{ label: "Branch", value: existing.worktreeBranch, monospace: true }]
                : []),
              ...(existing.folderPath
                ? [{ label: "Path", value: existing.folderPath, monospace: true }]
                : []),
            ],
            warnings,
            payload: { workspaceId: existing.id },
            approveLabel: "Remove Worktree",
            remoteSupported: false,
          });
          options.present(ref);
          return jsonResult({
            status: "proposal_shown",
            proposalId: view.id,
            workspaceId: existing.id,
          });
        }
        case "propose_enable_workspace_mcp":
        case "propose_enable_workspace_skill": {
          if (!targetWsId) throw new Error("Provide workspaceId or run inside a workspace.");
          if (!args.targetId) throw new Error("Provide targetId to enable.");
          options.canPresent?.();
          const existing = await requireAllowedWorkspace(targetWsId);
          const capabilityKind = args.action === "propose_enable_workspace_mcp" ? "mcp" : "skill";
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.currentWorkspaceId,
            kind: "workspace.toggle_mcp",
            title: `Enable ${capabilityKind === "mcp" ? "MCP" : "Skill"} in ${existing.name}`,
            summary: `Re-enable "${args.targetId}" for workspace "${existing.name}".`,
            details: [
              { label: "Workspace", value: existing.name },
              {
                label: capabilityKind === "mcp" ? "MCP server" : "Skill",
                value: args.targetId,
                monospace: true,
              },
            ],
            payload: {
              workspaceId: existing.id,
              capabilityKind,
              targetId: args.targetId,
              enabled: true,
            },
            approveLabel: "Enable",
            remoteSupported: false,
          });
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }
        default:
          throw new Error("Unsupported aiden_manage_workspaces action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "List/switch workspaces & git worktrees, disable workspace MCPs/skills, or propose adding/removing workspaces & worktrees.",
  );
}
