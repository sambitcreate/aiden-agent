import path from "node:path";
import type { Workspace } from "../types.js";

/**
 * Resolves the root project workspace id for a managed worktree so that
 * approval rules owned by the source workspace apply to the worktree.
 *
 * Uses the persisted `managedWorktree.sourceWorkspaceId` when present, and
 * falls back to matching a non-worktree workspace by canonical `repositoryPath`
 * for legacy worktree records created before `sourceWorkspaceId` existed.
 */
export async function resolveWorktreeSourceWorkspaceId(
  workspaceId: string,
  lookup: {
    getWorkspace(id: string): Promise<Workspace | undefined>;
    listWorkspaces(): Promise<Workspace[]>;
  },
): Promise<string | undefined> {
  const workspace = await lookup.getWorkspace(workspaceId);
  const managed = workspace?.managedWorktree;
  if (!managed) return undefined;
  if (managed.sourceWorkspaceId && managed.sourceWorkspaceId !== workspaceId) {
    return managed.sourceWorkspaceId;
  }
  const repoPath = path.resolve(managed.repositoryPath);
  const workspaces = await lookup.listWorkspaces();
  const match = workspaces.find(
    (candidate) =>
      !candidate.managedWorktree &&
      candidate.id !== workspaceId &&
      candidate.folderPath !== undefined &&
      path.resolve(candidate.folderPath) === repoPath,
  );
  return match?.id;
}
