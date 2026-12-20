// Lazy-loaded IPC wrapper and query keys for per-turn Git checkpoints, turn diffs, and rollback.

import { invoke } from "./ipc-bridge";
import type {
  GitTurnCheckpointsResult,
  GitTurnDiffInput,
  GitTurnDiffResult,
  GitTurnRollbackInput,
  GitTurnRollbackResult,
} from "../shared/turn-checkpoints";

export const turnCheckpointsApi = {
  turnCheckpoints: (workspaceId: string, chatId: string) =>
    invoke<GitTurnCheckpointsResult>("git:turnCheckpoints", workspaceId, chatId),
  turnDiff: (workspaceId: string, input: GitTurnDiffInput) =>
    invoke<GitTurnDiffResult>("git:turnDiff", workspaceId, input),
  rollbackTurn: (workspaceId: string, input: GitTurnRollbackInput) =>
    invoke<GitTurnRollbackResult>("git:rollbackTurn", workspaceId, input),
};

export const turnCheckpointQueryKeys = {
  turnCheckpoints: (workspaceId: string | undefined, chatId: string | undefined) =>
    ["git-turn-checkpoints", workspaceId ?? "none", chatId ?? "none"] as const,
  turnDiff: (
    workspaceId: string | undefined,
    chatId: string | undefined,
    turnId: string | undefined,
    path?: string | null,
  ) =>
    [
      "git-turn-diff",
      workspaceId ?? "none",
      chatId ?? "none",
      turnId ?? "none",
      path ?? "all",
    ] as const,
};
