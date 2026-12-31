import { realpathSync } from "node:fs";
import { realpath } from "node:fs/promises";
import { join, resolve } from "node:path";
import { createHash } from "node:crypto";
import { JsonStore, readJson, readJsonAsync } from "./state.ts";
import { createCliWorkspaceApplication } from "./workspace-application.ts";
import { remoteDaemonCommand } from "./daemon-control.ts";
import { acquireLease } from "./state.ts";
import {
  WorkspaceFolderMissingError,
  workspaceFolderMissing,
  workspaceFolderRemoteRefusalText,
} from "../../../main/services/workspace-folder-presence.js";
import { workspaceFolderMissingMessage } from "../../../renderer/shared/workspace-folder-presence.js";

export type AccessTier = "full" | "ask" | "none";
export interface CliWorkspace {
  id: string;
  name: string;
  folderPath: string;
  access: AccessTier;
  scratch?: true;
  createdAt?: number;
  updatedAt?: number;
  memoryEnabled?: boolean;
  managedWorktree?: import("../../../main/services/types.js").ManagedWorktree;
}
export const workspaceId = (folder: string) =>
  `cli-${createHash("sha256").update(folder).digest("hex").slice(0, 24)}`;
export const workspaceStore = (agentDir: string) =>
  new JsonStore<CliWorkspace[]>(join(agentDir, "workspaces.json"), []);
function assertValidAccessTier(tier: unknown): AccessTier {
  if (tier !== "ask" && tier !== "full" && tier !== "none")
    throw new Error("Invalid workspace access tier.");
  return tier;
}
function canonicalFolderMatches(folderPath: string): boolean {
  if (!folderPath) return false;
  try {
    return realpathSync(folderPath) === folderPath;
  } catch {
    return false;
  }
}
async function canonicalFolderMatchesAsync(folderPath: string): Promise<boolean> {
  if (!folderPath) return false;
  try {
    return (await realpath(folderPath)) === folderPath;
  } catch {
    return false;
  }
}
export function accessFor(agentDir: string, cwd: string): AccessTier {
  if (!cwd) return "none";
  let canonical: string;
  try {
    canonical = realpathSync(cwd);
  } catch {
    return "none";
  }
  const entries = readJson<CliWorkspace[]>(join(agentDir, "workspaces.json"), []);
  const entry = entries.find((item) => item.folderPath === canonical);
  if (!entry) return "none";
  const tier = assertValidAccessTier(entry.access);
  if (tier === "none" || !canonicalFolderMatches(entry.folderPath)) return "none";
  return tier;
}
export async function accessForAsync(agentDir: string, cwd: string): Promise<AccessTier> {
  if (!cwd) return "none";
  let canonical: string;
  try {
    canonical = await realpath(cwd);
  } catch {
    return "none";
  }
  const entries = await readJsonAsync<CliWorkspace[]>(join(agentDir, "workspaces.json"), []);
  const entry = entries.find((item) => item.folderPath === canonical);
  if (!entry) return "none";
  const tier = assertValidAccessTier(entry.access);
  if (tier === "none" || !(await canonicalFolderMatchesAsync(entry.folderPath))) return "none";
  return tier;
}
export function accessForWorkspace(agentDir: string, workspaceId: string): AccessTier {
  if (!workspaceId) return "none";
  const entries = readJson<CliWorkspace[]>(join(agentDir, "workspaces.json"), []);
  const entry = entries.find((item) => item.id === workspaceId);
  if (!entry) return "none";
  const tier = assertValidAccessTier(entry.access);
  if (tier === "none" || !canonicalFolderMatches(entry.folderPath)) return "none";
  return tier;
}
export async function accessForWorkspaceAsync(
  agentDir: string,
  workspaceId: string,
): Promise<AccessTier> {
  if (!workspaceId) return "none";
  const entries = await readJsonAsync<CliWorkspace[]>(join(agentDir, "workspaces.json"), []);
  const entry = entries.find((item) => item.id === workspaceId);
  if (!entry) return "none";
  const tier = assertValidAccessTier(entry.access);
  if (tier === "none" || !(await canonicalFolderMatchesAsync(entry.folderPath))) return "none";
  return tier;
}
/**
 * Refuse work in a workspace whose folder is gone, as the desktop does,
 * before any provider request or tool runs. Without it a turn would reach
 * the model and every tool would fail with `spawn ... ENOENT`. A chat turn's
 * message is the path-free sentence phones show; a scheduled run's names the
 * workspace, as the desktop's does, without the server's path.
 */
export async function assertCliWorkspaceFolderPresent(
  record: Pick<CliWorkspace, "name" | "folderPath" | "access" | "managedWorktree">,
  purpose: "turn" | "scheduled",
): Promise<void> {
  const workspace = {
    name: record.name,
    folderPath: record.folderPath || undefined,
    permission: record.access,
    managedWorktree: record.managedWorktree,
  };
  if (!(await workspaceFolderMissing(workspace))) return;
  throw new WorkspaceFolderMissingError(
    workspace,
    purpose === "turn"
      ? workspaceFolderRemoteRefusalText(workspace, "server")
      : workspaceFolderMissingMessage(record.name),
  );
}
export async function workspaceCommand(
  agentDir: string,
  args: string[],
  application?: ReturnType<typeof createCliWorkspaceApplication>["application"],
): Promise<unknown> {
  if (!application) {
    try {
      return await remoteDaemonCommand(agentDir, "workspace", args);
    } catch (error) {
      if (!["ENOENT", "ECONNREFUSED"].includes((error as NodeJS.ErrnoException).code ?? ""))
        throw error;
    }
    const release = acquireLease(join(agentDir, "serve"));
    try {
      return await workspaceCommand(
        agentDir,
        args,
        createCliWorkspaceApplication(agentDir, {
          cancelGeneration: async () => {},
          cancelSchedules: async () => {},
          resumeSchedules: async () => {},
        }).application,
      );
    } finally {
      release();
    }
  }
  const [action = "list", target, tier] = args;
  const project = (workspace: import("../../../main/services/types.js").Workspace) => ({
    ...workspace,
    folderPath: workspace.folderPath ?? "",
    access: workspace.permission,
  });
  if (action === "list") return (await application.list()).map(project);
  if (action === "scratch") return project(await application.createScratch());
  if (!target)
    throw new Error(
      "Usage: workspace list | add <path> | remove <id> | access <id> <full|ask|none> | scratch",
    );
  if (action === "add")
    return project(await application.createFromFolder(realpathSync(resolve(target))));
  const workspace = (await application.list()).find(
    (entry) => entry.id === target || entry.folderPath === resolve(target),
  );
  if (!workspace) throw new Error("Workspace not found.");
  if (action === "remove") {
    await application.remove(workspace.id);
    return project(workspace);
  }
  if (action !== "access" || !["full", "ask", "none"].includes(tier))
    throw new Error("Expected access <id> <full|ask|none>.");
  return project(await application.update(workspace.id, { permission: tier }));
}
