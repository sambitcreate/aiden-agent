import type { WorkspaceSettingsTab } from "./workspace-settings-view";

export interface OpenWorkspaceSettingsRequest {
  workspaceId: string;
  tab: WorkspaceSettingsTab;
  returnFocus?: HTMLElement | null;
}

export interface WorkspaceSettingsReturnContext {
  workspaceId: string;
  workspaceName: string;
  tab: WorkspaceSettingsTab;
}

const openListeners = new Set<(request: OpenWorkspaceSettingsRequest) => void>();
const returnContextListeners = new Set<() => void>();
let returnContext: WorkspaceSettingsReturnContext | null = null;

function notifyReturnContextListeners(): void {
  for (const listener of returnContextListeners) {
    listener();
  }
}

/** Stores the workspace and tab to reopen when returning from global Settings. */
export function setWorkspaceSettingsReturnContext(
  next: WorkspaceSettingsReturnContext | null,
): void {
  returnContext = next;
  notifyReturnContextListeners();
}

export function getWorkspaceSettingsReturnContext(): WorkspaceSettingsReturnContext | null {
  return returnContext;
}

export function clearWorkspaceSettingsReturnContext(): void {
  if (returnContext === null) return;
  returnContext = null;
  notifyReturnContextListeners();
}

/** Reads and clears any stored Settings return context in one step. */
export function consumeWorkspaceSettingsReturnContext(): WorkspaceSettingsReturnContext | null {
  const current = returnContext;
  if (current !== null) {
    returnContext = null;
    notifyReturnContextListeners();
  }
  return current;
}

export function subscribeWorkspaceSettingsReturnContext(listener: () => void): () => void {
  returnContextListeners.add(listener);
  return () => {
    returnContextListeners.delete(listener);
  };
}

/** Opens Workspace settings for one workspace, on the given tab. */
export function openWorkspaceSettings(
  workspaceId: string,
  tab: WorkspaceSettingsTab = "general",
): void {
  clearWorkspaceSettingsReturnContext();
  const returnFocus =
    typeof document !== "undefined" && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;
  for (const listener of openListeners) {
    listener({ workspaceId, tab, returnFocus });
  }
}

export function subscribeWorkspaceSettingsOpen(
  listener: (request: OpenWorkspaceSettingsRequest) => void,
): () => void {
  openListeners.add(listener);
  return () => {
    openListeners.delete(listener);
  };
}
