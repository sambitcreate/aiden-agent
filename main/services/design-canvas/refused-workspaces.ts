/**
 * Authoritative main-process tracker of workspaces whose open or stashed
 * Design canvas in a renderer window currently holds unpersisted refused edits.
 *
 * Scoped per sender window so reload/crash/close clears only that window's
 * entries, while cross-window workspace mutations (such as Quick Chat attaching
 * a No-workspace chat to a project) acquire `beginMoveCommit(workspaceId)` to
 * linearize against concurrent invalid saves.
 */

export const REFUSED_DESIGN_MOVE_ERROR =
  "Resolve or discard the unsaved Design canvas error before moving this chat.";

export interface DesignRefusedWorkspaces {
  mark(sender: object, workspaceId: string): void;
  clear(sender: object, workspaceId: string): void;
  clearSender(sender: object): void;
  clearWorkspace(workspaceId: string): void;
  has(workspaceId: string): boolean;
  /**
   * Asserts `workspaceId` has no refused edits and opens a commit barrier until
   * the returned release callback runs. While held, concurrent invalid saves
   * targeting `workspaceId` wait on `waitForMoveCommit` before deciding whether
   * to mark or return `moved`.
   */
  beginMoveCommit(workspaceId: string): () => void;
  isMoveCommitting(workspaceId: string): boolean;
  waitForMoveCommit(workspaceId: string): Promise<void>;
}

interface PendingCommit {
  readonly promise: Promise<void>;
  readonly resolve: () => void;
}

export function createDesignRefusedWorkspaces(): DesignRefusedWorkspaces {
  const bySender = new Map<object, Set<string>>();
  const committingMoves = new Map<string, Set<PendingCommit>>();

  const has = (workspaceId: string): boolean => {
    for (const workspaces of bySender.values()) {
      if (workspaces.has(workspaceId)) return true;
    }
    return false;
  };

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
    has,
    beginMoveCommit(workspaceId) {
      if (has(workspaceId)) {
        throw new Error(REFUSED_DESIGN_MOVE_ERROR);
      }
      let resolve!: () => void;
      const promise = new Promise<void>((res) => {
        resolve = res;
      });
      const pending: PendingCommit = { promise, resolve };
      let active = committingMoves.get(workspaceId);
      if (!active) {
        active = new Set();
        committingMoves.set(workspaceId, active);
      }
      active.add(pending);
      let released = false;
      return () => {
        if (released) return;
        released = true;
        const current = committingMoves.get(workspaceId);
        if (current) {
          current.delete(pending);
          if (current.size === 0) committingMoves.delete(workspaceId);
        }
        pending.resolve();
      };
    },
    isMoveCommitting(workspaceId) {
      const active = committingMoves.get(workspaceId);
      return active !== undefined && active.size > 0;
    },
    async waitForMoveCommit(workspaceId) {
      while (true) {
        const active = committingMoves.get(workspaceId);
        if (!active || active.size === 0) return;
        await Promise.all([...active].map((entry) => entry.promise));
      }
    },
  };
}

export const designRefusedWorkspaces = createDesignRefusedWorkspaces();
