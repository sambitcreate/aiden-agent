// Workspace memory is scoped by a hash of the workspace's folder, so pointing
// a workspace at a new folder must move its memory to the new folder's scope.
// The workspace record and the memory database are separate stores, so the
// move is written down first, as an intent, and cleared only once the memory
// has moved. A move that failed (a busy database) or never ran (a crash after
// the record was saved) is finished on the next launch.

export interface FolderMemoryMove {
  workspaceId: string;
  /** Memory scope id of the folder the workspace left. */
  from: string;
  /** Memory scope id of the folder the workspace now uses. */
  to: string;
}

export interface FolderMemoryMovesDeps {
  /** Pending moves, oldest first; empty when nothing is pending. */
  read(): Promise<FolderMemoryMove[]>;
  /** Durably replace the pending moves. */
  write(moves: readonly FolderMemoryMove[]): Promise<void>;
  /** Move every fact and indexed document from one scope to another. */
  moveScope(from: string, to: string): Promise<void>;
  /**
   * The memory scope id of the workspace's folder now, or undefined when the
   * workspace no longer exists or has no folder.
   */
  currentScope(workspaceId: string): Promise<string | undefined>;
  logError(message: string, error: unknown): void;
}

export interface FolderMemoryMoveIntent {
  /**
   * Call once the workspace record is (or is not) saved. A saved change moves
   * the memory now; an unsaved one forgets the intent. Never throws: a move
   * that fails stays pending for the next launch.
   */
  finish(saved: boolean): Promise<void>;
}

function sameMove(a: FolderMemoryMove, b: FolderMemoryMove): boolean {
  return a.workspaceId === b.workspaceId && a.from === b.from && a.to === b.to;
}

export function createFolderMemoryMoves(deps: FolderMemoryMovesDeps) {
  // One writer at a time, so a launch-time settle and a folder change never
  // overwrite each other's view of the file.
  let queue: Promise<unknown> = Promise.resolve();
  const serialized = <T>(run: () => Promise<T>): Promise<T> => {
    const next = queue.then(run, run);
    queue = next.catch(() => undefined);
    return next;
  };
  // Intents whose record save is still in progress in this process. A settle
  // must not judge them by the record yet.
  const inFlight: FolderMemoryMove[] = [];

  async function settleLocked(): Promise<void> {
    const pending = await deps.read();
    if (pending.length === 0) return;
    const remaining: FolderMemoryMove[] = [];
    const blocked = new Set<string>();
    for (const [index, move] of pending.entries()) {
      if (inFlight.some((entry) => sameMove(entry, move)) || blocked.has(move.workspaceId)) {
        remaining.push(move);
        continue;
      }
      const current = await deps.currentScope(move.workspaceId);
      if (current === undefined) continue; // The workspace is gone.
      // The save landed if the record points at the new folder now, or if a
      // later change of this workspace started from it (a change begins only
      // from the folder the record holds). A later change that started
      // anywhere else proves this one never landed.
      const landed =
        current === move.to ||
        pending
          .slice(index + 1)
          .some((later) => later.workspaceId === move.workspaceId && later.from === move.to);
      if (!landed) continue;
      try {
        await deps.moveScope(move.from, move.to);
      } catch (error) {
        deps.logError(
          "Could not move a workspace's memory to its new folder; will retry on next launch.",
          error,
        );
        remaining.push(move);
        // Later moves of this workspace depend on this one landing first.
        blocked.add(move.workspaceId);
      }
    }
    if (remaining.length !== pending.length) await deps.write(remaining);
  }

  return {
    /**
     * Record that a workspace is about to change folders, before its record
     * is saved. Throws when the intent cannot be written, so the folder change
     * stops rather than leave memory behind with no record of it.
     */
    async begin(move: FolderMemoryMove): Promise<FolderMemoryMoveIntent> {
      await serialized(async () => {
        const pending = await deps.read();
        await deps.write([...pending, move]);
        inFlight.push(move);
      });
      let finished = false;
      return {
        finish: async (saved) => {
          if (finished) return;
          finished = true;
          const flying = inFlight.findIndex((entry) => sameMove(entry, move));
          if (flying >= 0) inFlight.splice(flying, 1);
          await serialized(async () => {
            if (!saved) {
              const pending = await deps.read();
              const index = pending.findIndex((entry) => sameMove(entry, move));
              if (index >= 0) await deps.write(pending.filter((_, i) => i !== index));
              return;
            }
            await settleLocked();
          }).catch((error: unknown) => {
            deps.logError(
              "Could not finish moving a workspace's memory; will retry on next launch.",
              error,
            );
          });
        },
      };
    },

    /** Finish moves left pending by a failure or a crash. Never throws. */
    settle(): Promise<void> {
      return serialized(settleLocked).catch((error: unknown) => {
        deps.logError("Could not finish pending workspace memory moves.", error);
      });
    },
  };
}

export type FolderMemoryMoves = ReturnType<typeof createFolderMemoryMoves>;

/** Validates the pending-moves file; anything malformed is dropped. */
export function parseFolderMemoryMoves(value: unknown): FolderMemoryMove[] {
  const moves = (value as { moves?: unknown } | null)?.moves;
  if (!Array.isArray(moves)) return [];
  return moves.flatMap((entry: unknown) => {
    const move = entry as Partial<Record<keyof FolderMemoryMove, unknown>> | null;
    return move &&
      typeof move.workspaceId === "string" &&
      move.workspaceId &&
      typeof move.from === "string" &&
      move.from &&
      typeof move.to === "string" &&
      move.to &&
      move.from !== move.to
      ? [{ workspaceId: move.workspaceId, from: move.from, to: move.to }]
      : [];
  });
}
