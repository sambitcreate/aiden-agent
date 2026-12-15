import * as fs from "node:fs/promises";
import path from "node:path";
import type { Workspace } from "../types.js";
import { repositoryRelativePath } from "../repository-identity.js";

export interface WorktreeSourceWorkspaceLookup {
  getWorkspace(id: string): Promise<Workspace | undefined>;
  listWorkspaces(): Promise<Workspace[]>;
}

/**
 * What resolving a workspace's root source project found:
 * - `not-worktree`: an ordinary workspace, with no source to inherit;
 * - `resolved`: a managed worktree with a validated root workspace id;
 * - `unresolved`: a managed worktree whose root could not be validated.
 */
export type WorktreeSourceWorkspaceResolution =
  | { status: "not-worktree" }
  | { status: "resolved"; workspaceId: string }
  | { status: "unresolved" };

interface CanonicalPath {
  value: string;
  real: boolean;
}

async function canonicalPath(target: string): Promise<CanonicalPath> {
  const resolved = path.resolve(target);
  try {
    return { value: await fs.realpath(resolved), real: true };
  } catch {
    return { value: resolved, real: false };
  }
}

function sameCanonicalPath(left: CanonicalPath, right: CanonicalPath): boolean {
  if (left.value === right.value) return true;
  if (process.platform !== "darwin" && process.platform !== "win32") return false;
  // Existing paths resolve to their on-disk spelling above. Case-fold only a
  // missing path's fallback on case-insensitive platforms.
  return !left.real || !right.real ? left.value.toLowerCase() === right.value.toLowerCase() : false;
}

function isRootWorkspace(candidate: Workspace): boolean {
  return !candidate.managedWorktree && !candidate.scratch && !candidate.noWorkspace;
}

async function sameRepository(
  left: NonNullable<Workspace["managedWorktree"]>,
  right: NonNullable<Workspace["managedWorktree"]>,
): Promise<boolean> {
  const [a, b] = await Promise.all([
    canonicalPath(left.repositoryPath),
    canonicalPath(right.repositoryPath),
  ]);
  return sameCanonicalPath(a, b);
}

async function worktreeWorkspaceSubpath(
  workspace: Workspace,
  managed: NonNullable<Workspace["managedWorktree"]>,
): Promise<string | undefined> {
  if (!workspace.folderPath) return undefined;
  const [worktree, folder] = await Promise.all([
    canonicalPath(managed.worktreePath),
    canonicalPath(workspace.folderPath),
  ]);
  const canonical = repositoryRelativePath(worktree.value, folder.value);
  if (canonical !== undefined) return canonical;
  return repositoryRelativePath(
    path.resolve(managed.worktreePath),
    path.resolve(workspace.folderPath),
  );
}

async function findRootByPath(
  workspace: Workspace,
  managed: NonNullable<Workspace["managedWorktree"]>,
  lookup: WorktreeSourceWorkspaceLookup,
): Promise<string | undefined> {
  const subpath = await worktreeWorkspaceSubpath(workspace, managed);
  if (subpath === undefined) return undefined;
  const [repository, workspaces] = await Promise.all([
    canonicalPath(managed.repositoryPath),
    lookup.listWorkspaces(),
  ]);
  const segments = subpath === "" ? [] : subpath.split("/");
  const expected = await canonicalPath(
    segments.length > 0 ? path.join(repository.value, ...segments) : repository.value,
  );
  const matches: Workspace[] = [];
  for (const candidate of workspaces) {
    if (candidate.id === workspace.id || !candidate.folderPath || !isRootWorkspace(candidate))
      continue;
    const folder = await canonicalPath(candidate.folderPath);
    if (sameCanonicalPath(expected, folder)) matches.push(candidate);
  }
  // No match, or more than one workspace claiming the same folder: never guess.
  return matches.length === 1 ? matches[0]!.id : undefined;
}

async function resolveRoot(
  workspaceId: string,
  lookup: WorktreeSourceWorkspaceLookup,
  visited: Set<string>,
): Promise<string | undefined> {
  const workspace = await lookup.getWorkspace(workspaceId);
  const managed = workspace?.managedWorktree;
  if (!workspace || !managed) return undefined;
  const persisted = managed.sourceWorkspaceId?.trim();
  if (persisted && persisted !== workspaceId && !visited.has(persisted)) {
    const candidate = await lookup.getWorkspace(persisted);
    if (candidate && isRootWorkspace(candidate)) return candidate.id;
    if (candidate?.managedWorktree && (await sameRepository(managed, candidate.managedWorktree))) {
      visited.add(persisted);
      const root = await resolveRoot(persisted, lookup, visited);
      if (root) return root;
    }
  }
  return findRootByPath(workspace, managed, lookup);
}

/**
 * Resolves the root project workspace for a managed worktree so that the
 * workspace's restrictive approval rules (Block and Ask) apply to the worktree.
 *
 * A persisted `managedWorktree.sourceWorkspaceId` is trusted only when it names
 * an existing root workspace (walking nested worktree ancestors with cycle
 * checking). Missing, dangling, self-referential or non-root ids fall back to
 * matching the worktree's folder to a root workspace by its canonical
 * repository path and workspace subfolder; symlinks and path spelling drift are
 * normalized through `realpath`.
 */
export async function resolveWorktreeSourceWorkspace(
  workspaceId: string,
  lookup: WorktreeSourceWorkspaceLookup,
): Promise<WorktreeSourceWorkspaceResolution> {
  const workspace = await lookup.getWorkspace(workspaceId);
  if (!workspace?.managedWorktree) return { status: "not-worktree" };
  const root = await resolveRoot(workspaceId, lookup, new Set([workspaceId]));
  return root ? { status: "resolved", workspaceId: root } : { status: "unresolved" };
}

/** The resolved root workspace id, if the workspace is a worktree with a root. */
export async function resolveWorktreeSourceWorkspaceId(
  workspaceId: string,
  lookup: WorktreeSourceWorkspaceLookup,
): Promise<string | undefined> {
  const resolved = await resolveWorktreeSourceWorkspace(workspaceId, lookup);
  return resolved.status === "resolved" ? resolved.workspaceId : undefined;
}
