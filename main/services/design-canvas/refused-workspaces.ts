/**
 * Authoritative main-process tracker of workspaces whose open or stashed
 * Design canvas in a renderer window currently holds unpersisted refused edits.
 *
 * Scoped per sender window so reload/crash/close clears only that window's
 * entries, while cross-window workspace mutations (such as Quick Chat attaching
 * a No-workspace chat to a project) consult `has(workspaceId)` before moving
 * or releasing the source workspace.
 */

export interface DesignRefusedWorkspaces {
  mark(sender: object, workspaceId: string): void;
  clear(sender: object, workspaceId: string): void;
  clearSender(sender: object): void;
  clearWorkspace(workspaceId: string): void;
  has(workspaceId: string): boolean;
}

export function createDesignRefusedWorkspaces(): DesignRefusedWorkspaces {
  const bySender = new Map<object, Set<string>>();
  return {
    mark(sender, workspaceId) {
      let workspaces = bySender.get(sender);
      if (!workspaces) {
        workspaces = new Set();
        bySender.set(sender, workspaces);
      }
      workspaces.add(workspaceId);
    },
    clear(sender, workspaceId) {
      const workspaces = bySender.get(sender);
      if (!workspaces) return;
      workspaces.delete(workspaceId);
      if (workspaces.size === 0) bySender.delete(sender);
    },
    clearSender(sender) {
      bySender.delete(sender);
    },
    clearWorkspace(workspaceId) {
      for (const [sender, workspaces] of bySender) {
        workspaces.delete(workspaceId);
        if (workspaces.size === 0) bySender.delete(sender);
      }
    },
    has(workspaceId) {
      for (const workspaces of bySender.values()) {
        if (workspaces.has(workspaceId)) return true;
      }
      return false;
    },
  };
}

export const designRefusedWorkspaces = createDesignRefusedWorkspaces();
