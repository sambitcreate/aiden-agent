import type { AppearanceConfig } from "../shared/appearance";
import type { Workspace } from "./types";
import { DEFAULT_PATH_TRUNCATE_LENGTH, pathTextEdge, truncatePathMiddle } from "./truncate-path";

export type WorkspacePathPreferences = Pick<
  AppearanceConfig,
  "showWorkspacePaths" | "workspacePathFormat"
>;

const displayNameMapCache = new WeakMap<readonly Workspace[], ReadonlyMap<string, string>>();

function disambiguatedDisplayName(workspace: Workspace, peers: readonly Workspace[]): string {
  if (peers.length === 0) return workspace.name;
  let length = Math.min(4, workspace.id.length);
  while (
    length < workspace.id.length &&
    peers.some(
      (entry) =>
        entry.id !== workspace.id && entry.id.slice(-length) === workspace.id.slice(-length),
    )
  )
    length += 1;
  return `${workspace.name} · ${workspace.id.slice(-length)}`;
}

/** Precomputes stable, path-free display names for all workspaces in O(W). */
export function workspaceDisplayNameMap(
  workspaces: readonly Workspace[],
): ReadonlyMap<string, string> {
  const byLowerName = new Map<string, Workspace[]>();
  for (const entry of workspaces) {
    const key = entry.name.toLocaleLowerCase();
    const group = byLowerName.get(key);
    if (group) group.push(entry);
    else byLowerName.set(key, [entry]);
  }
  const result = new Map<string, string>();
  for (const group of byLowerName.values()) {
    if (group.length === 1) {
      const only = group[0]!;
      result.set(only.id, only.name);
      continue;
    }
    for (const entry of group) {
      const peers = group.filter((other) => other.id !== entry.id);
      result.set(entry.id, disambiguatedDisplayName(entry, peers));
    }
  }
  return result;
}

/** A stable, path-free identity for duplicate names, independent of search/order. */
export function workspaceDisplayName(
  workspace: Workspace,
  workspaces: readonly Workspace[],
): string {
  let map = displayNameMapCache.get(workspaces);
  if (!map) {
    map = workspaceDisplayNameMap(workspaces);
    displayNameMapCache.set(workspaces, map);
  }
  const cached = map.get(workspace.id);
  if (cached !== undefined) return cached;
  const lower = workspace.name.toLocaleLowerCase();
  const peers = workspaces.filter(
    (entry) => entry.id !== workspace.id && entry.name.toLocaleLowerCase() === lower,
  );
  return disambiguatedDisplayName(workspace, peers);
}

/** Display only: never use a shortened path for filesystem operations. */
export function formatWorkspacePath(
  path: string,
  format: AppearanceConfig["workspacePathFormat"],
  maxLength = DEFAULT_PATH_TRUNCATE_LENGTH,
): string {
  const value = path;
  const limit = Math.max(0, Math.floor(maxLength));
  if (limit === 0) return "";
  if (value.length <= limit) return value;
  if (limit === 1) return "…";
  if (format === "start") return `${pathTextEdge(value, limit - 1, "start")}…`;
  if (format === "end") {
    const separator = value.includes("/") ? "/" : "\\";
    const tail = pathTextEdge(value, limit - 1, "end");
    const boundary = tail.indexOf(separator);
    return `…${boundary >= 0 && boundary < tail.length - 1 ? tail.slice(boundary) : tail}`;
  }
  return truncatePathMiddle(value, limit);
}

export function workspaceSecondaryLabel(
  workspace: Workspace,
  preferences: WorkspacePathPreferences,
): string {
  const branch = workspace.managedWorktree?.branch;
  const path =
    preferences.showWorkspacePaths && workspace.folderPath
      ? formatWorkspacePath(workspace.folderPath, preferences.workspacePathFormat)
      : undefined;
  return (
    [branch, path].filter(Boolean).join(" · ") ||
    (workspace.folderPath ? "" : `No folder · ${workspace.id.slice(0, 8)}`)
  );
}
