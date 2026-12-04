// Cache-first component board snapshot client (design mode v2 Phase 6a, S393,
// S396). Mirrors `useDesignAppsSnapshot` in `design-app-chip.tsx`: returns the
// last cached snapshot immediately, fetches a fresh snapshot once per mount,
// merges concurrent broadcasts by per-board `revision`, and streams updates
// from `designApp:boardStatus`.

import * as React from "react";
import { designAppApi } from "../lib/ipc-design";
import type { DesignBoardSnapshot, DesignBoardStatus } from "../shared/design-app";

const snapshots = new Map<string, DesignBoardSnapshot>();
const chatWorkspaces = new Map<string, string>();
let broadcasts = 0;
const broadcastAt = new Map<string, number>();

/** For tests: forget every cached board snapshot. */
export function resetDesignBoardClientForTests(): void {
  snapshots.clear();
  chatWorkspaces.clear();
  broadcastAt.clear();
  broadcasts = 0;
}

function cachedFor(chatId: string): DesignBoardSnapshot | undefined {
  const workspaceId = chatWorkspaces.get(chatId);
  return workspaceId === undefined ? undefined : snapshots.get(workspaceId);
}

/**
 * Pure revision merge when a fresh read returns after a broadcast arrived for
 * the same workspace: keeps the broadcast's board list and takes whichever
 * status has the higher `revision` per `appRoot`.
 */
export function mergeBoardSnapshotRead(
  read: DesignBoardSnapshot,
  known: DesignBoardSnapshot | undefined,
  broadcastArrivedDuringRead: boolean,
): DesignBoardSnapshot {
  if (!known || !broadcastArrivedDuringRead) return read;
  const readByRoot = new Map(read.boards.map((board) => [board.appRoot, board]));
  return {
    ...known,
    boards: known.boards.map((board) => {
      const other = readByRoot.get(board.appRoot);
      return other && other.revision > board.revision ? other : board;
    }),
  };
}

function settledRead(read: DesignBoardSnapshot, asked: number): DesignBoardSnapshot {
  const known = snapshots.get(read.workspaceId);
  return mergeBoardSnapshotRead(read, known, (broadcastAt.get(read.workspaceId) ?? 0) > asked);
}

/** Look up one app root's component board status from a workspace snapshot. */
export function boardStatusFor(
  snapshot: DesignBoardSnapshot | null | undefined,
  appRoot: string | undefined,
): DesignBoardStatus | undefined {
  if (!snapshot) return undefined;
  const target = appRoot ?? ".";
  return snapshot.boards.find((board) => board.appRoot === target);
}

export type DesignBoardClientApi = Pick<typeof designAppApi, "boardStatus" | "onBoardStatus">;

/**
 * The chat's workspace component board snapshot: cache-first, fresh read once
 * per mount, then live broadcasts. `undefined` before first read; `null` when
 * disabled or refused.
 */
export function useDesignBoardSnapshot(
  chatId: string,
  enabled: boolean,
  api: DesignBoardClientApi = designAppApi,
): DesignBoardSnapshot | null | undefined {
  const [snapshot, setSnapshot] = React.useState<DesignBoardSnapshot | null | undefined>(() =>
    enabled ? cachedFor(chatId) : null,
  );

  React.useEffect(() => {
    if (!enabled) {
      setSnapshot(null);
      return;
    }
    setSnapshot(cachedFor(chatId));
    let live = true;
    const unsubscribe = api.onBoardStatus((next) => {
      if (!next || typeof next.workspaceId !== "string" || !Array.isArray(next.boards)) return;
      snapshots.set(next.workspaceId, next);
      broadcastAt.set(next.workspaceId, (broadcasts += 1));
      if (live && chatWorkspaces.get(chatId) === next.workspaceId) setSnapshot(next);
    });
    const asked = broadcasts;
    api.boardStatus(chatId).then(
      (answer) => {
        if (!live) return;
        const read = settledRead(answer, asked);
        chatWorkspaces.set(chatId, read.workspaceId);
        snapshots.set(read.workspaceId, read);
        setSnapshot(read);
      },
      () => {
        if (live) setSnapshot(null);
      },
    );
    return () => {
      live = false;
      unsubscribe();
    };
  }, [chatId, enabled, api]);

  return snapshot;
}
