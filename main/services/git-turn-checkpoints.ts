// Turn-scoped Git checkpoint orchestration: pre/post capture, bounded diff
// queries, retention pruning, and isolation-guarded rollback.

import {
  DEFAULT_TURN_CHECKPOINT_RETENTION,
  TURN_CHECKPOINT_VERSION,
  type GitTurnCheckpointListItem,
  type GitTurnCheckpointsResult,
  type GitTurnDiffInput,
  type GitTurnDiffResult,
  type GitTurnRollbackInput,
  type GitTurnRollbackResult,
  type TurnCheckpointSummaryV1,
} from "../../renderer/shared/turn-checkpoints.js";
import type { Workspace } from "../../renderer/shared/ipc-workspace-git-contracts.js";
import {
  checkTurnRollbackSafety,
  type RuntimeCheckpointRestoreSafetyDeps,
} from "./checkpoint-restore-safety.js";
import {
  gitCaptureTurnCheckpoint,
  gitDiffTurnCheckpoints,
  gitInfo,
  gitListTurnCheckpointRefs,
  gitPruneTurnCheckpoints,
  gitRestoreTurnCheckpoint,
  type TurnCheckpointCapture,
} from "./git.js";
import type { Chat } from "./types.js";

export interface TurnCheckpointChatStore {
  get(chatId: string): Promise<Chat | null>;
  getWithImageReferences?(chatId: string): Promise<Chat | null>;
  readWithImageReferencesReadOnly?<T>(
    chatId: string,
    project: (chat: Chat | null) => T,
  ): Promise<T>;
  markTurnCheckpointRolledBack(
    chatId: string,
    turnId: string,
    rolledBackAt: number,
  ): Promise<Chat | null>;
}

type TurnCheckpointReadStore = Pick<TurnCheckpointChatStore, "get"> &
  Partial<
    Pick<TurnCheckpointChatStore, "getWithImageReferences" | "readWithImageReferencesReadOnly">
  >;

/**
 * Project checkpoint metadata from a chat without hydrating stored images from
 * disk or cloning cached chats. Falls back cleanly for minimal test doubles.
 */
async function projectTurnCheckpointChat<T>(
  chatStore: TurnCheckpointReadStore,
  chatId: string,
  project: (chat: Chat | null) => T,
): Promise<T> {
  if (chatStore.readWithImageReferencesReadOnly) {
    return chatStore.readWithImageReferencesReadOnly(chatId, project);
  }
  const chat = chatStore.getWithImageReferences
    ? await chatStore.getWithImageReferences(chatId)
    : await chatStore.get(chatId);
  return project(chat);
}

/**
 * Capture the pre-turn baseline checkpoint for a coding turn. Degrades
 * gracefully on non-Git folders or Git errors without blocking generation.
 */
export async function capturePreTurnCheckpoint(
  folderPath: string | undefined,
  chatId: string,
  turnId: string,
  signal?: AbortSignal,
  onWarn?: (message: string, error: unknown) => void,
): Promise<TurnCheckpointCapture | undefined> {
  if (!folderPath) return undefined;
  try {
    const info = await gitInfo(folderPath);
    if (!info.isRepo) return undefined;
    return await gitCaptureTurnCheckpoint(folderPath, chatId, turnId, "pre", signal);
  } catch (error) {
    onWarn?.(`Could not capture pre-turn Git checkpoint for chat ${chatId} turn ${turnId}.`, error);
    return undefined;
  }
}

/**
 * Capture the post-turn checkpoint, compute its bounded diff summary against
 * `preCapture`, and prune old checkpoint refs beyond the retention limit.
 * Never throws: failures log diagnostics and return `undefined`.
 */
export async function capturePostTurnCheckpointAndPrune(
  folderPath: string | undefined,
  chatId: string,
  turnId: string,
  preCapture: TurnCheckpointCapture | undefined,
  options?: {
    retentionCount?: number;
    signal?: AbortSignal;
    onWarn?: (message: string, error: unknown) => void;
  },
): Promise<TurnCheckpointSummaryV1 | undefined> {
  if (!folderPath || !preCapture) return undefined;
  try {
    const postCapture = await gitCaptureTurnCheckpoint(
      folderPath,
      chatId,
      turnId,
      "post",
      options?.signal,
    );
    let fileCount = 0;
    let additions = 0;
    let deletions = 0;
    if (preCapture.tree !== postCapture.tree) {
      const diff = await gitDiffTurnCheckpoints(
        folderPath,
        {
          chatId,
          turnId,
          preRef: preCapture.ref,
          postRef: postCapture.ref,
          preHead: preCapture.head,
          postHead: postCapture.head,
        },
        options?.signal,
      );
      fileCount = diff.summary.fileCount;
      additions = diff.summary.additions;
      deletions = diff.summary.deletions;
    }

    // Best-effort retention pruning so refs/aiden/checkpoints/<chatId>/ stays bounded.
    void gitPruneTurnCheckpoints(folderPath, chatId, {
      retentionCount: options?.retentionCount ?? DEFAULT_TURN_CHECKPOINT_RETENTION,
    }).catch((pruneError) => {
      options?.onWarn?.(`Could not prune old turn checkpoints for chat ${chatId}.`, pruneError);
    });

    return {
      version: TURN_CHECKPOINT_VERSION,
      turnId,
      preRef: preCapture.ref,
      postRef: postCapture.ref,
      preCommit: preCapture.commit,
      postCommit: postCapture.commit,
      ...(preCapture.head ? { preHead: preCapture.head } : {}),
      ...(postCapture.head ? { postHead: postCapture.head } : {}),
      ...(preCapture.usedCleanHeadFastPath || postCapture.usedCleanHeadFastPath
        ? { usedCleanHeadFastPath: true }
        : {}),
      fileCount,
      additions,
      deletions,
      hasChanges: fileCount > 0,
      capturedAt: Date.now(),
    };
  } catch (error) {
    options?.onWarn?.(
      `Could not capture post-turn Git checkpoint for chat ${chatId} turn ${turnId}.`,
      error,
    );
    return undefined;
  }
}

/** Extract persisted per-turn checkpoint summaries for a chat whose Git refs still exist, newest last. */
export async function listChatTurnCheckpoints(
  folderPath: string,
  chatId: string,
  chatStore: TurnCheckpointReadStore,
  workspaceId?: string,
): Promise<GitTurnCheckpointsResult> {
  const info = await gitInfo(folderPath);
  if (!info.isRepo) {
    return { isRepo: false, chatId, checkpoints: [] };
  }
  const persisted = await projectTurnCheckpointChat(chatStore, chatId, (chat) => {
    if (!chat || (workspaceId && chat.workspaceId !== workspaceId)) {
      return null;
    }
    const entries: GitTurnCheckpointListItem[] = [];
    for (const message of chat.messages) {
      if (message.role === "assistant" && message.turnCheckpoint) {
        entries.push({
          messageId: message.id,
          createdAt: message.createdAt,
          checkpoint: { ...message.turnCheckpoint },
        });
      }
    }
    return entries;
  });
  if (!persisted) {
    return { isRepo: true, chatId, checkpoints: [] };
  }
  const existingRefs = await gitListTurnCheckpointRefs(folderPath, chatId);
  const checkpoints = persisted.filter(
    ({ checkpoint }) => existingRefs.has(checkpoint.preRef) && existingRefs.has(checkpoint.postRef),
  );
  return { isRepo: true, chatId, checkpoints };
}

/** Query the bounded unified diff (or reverse patch) for one settled turn. */
export async function queryTurnCheckpointDiff(
  folderPath: string,
  input: GitTurnDiffInput,
  chatStore: TurnCheckpointReadStore,
  signal?: AbortSignal,
  workspaceId?: string,
): Promise<GitTurnDiffResult> {
  const found = await projectTurnCheckpointChat(chatStore, input.chatId, (chat) => {
    if (!chat) return null;
    const match = chat.messages.find(
      (message) => message.role === "assistant" && message.turnCheckpoint?.turnId === input.turnId,
    )?.turnCheckpoint;
    return {
      workspaceId: chat.workspaceId,
      checkpoint: match ? { ...match } : undefined,
    };
  });
  if (workspaceId && found && found.workspaceId !== workspaceId) {
    throw new Error("This chat does not belong to the selected workspace.");
  }
  const checkpoint = found?.checkpoint;
  if (!checkpoint) {
    throw new Error("No Git checkpoint was recorded for this turn.");
  }
  return gitDiffTurnCheckpoints(
    folderPath,
    {
      chatId: input.chatId,
      turnId: input.turnId,
      preRef: checkpoint.preRef,
      postRef: checkpoint.postRef,
      preHead: checkpoint.preHead,
      postHead: checkpoint.postHead,
      path: input.path,
      reverse: input.reverse,
      maxBytes: input.maxBytes,
    },
    signal,
  );
}

/**
 * Guarded rollback: runs the shared-checkout isolation guard first, failing
 * closed on shared checkouts, workspace mismatches, active generations, or
 * post-turn worktree divergence. Only restores working-tree files when
 * isolation and worktree state are verified.
 */
export async function rollbackChatTurnCheckpoint(
  folderPath: string,
  targetWorkspace: Workspace,
  input: GitTurnRollbackInput,
  deps: {
    chatStore: TurnCheckpointChatStore;
    safety: Omit<RuntimeCheckpointRestoreSafetyDeps, "targetChatId" | "targetWorkspace">;
  },
  signal?: AbortSignal,
): Promise<GitTurnRollbackResult> {
  const safety = await checkTurnRollbackSafety({
    ...deps.safety,
    targetChatId: input.chatId,
    targetWorkspace,
  });
  if (!safety.allowed) {
    return {
      ok: false,
      chatId: input.chatId,
      turnId: input.turnId,
      blocked: safety,
      error: safety.message,
    };
  }

  const found = await projectTurnCheckpointChat(deps.chatStore, input.chatId, (chat) => {
    if (!chat) return null;
    const match = chat.messages.find(
      (message) => message.role === "assistant" && message.turnCheckpoint?.turnId === input.turnId,
    )?.turnCheckpoint;
    return {
      workspaceId: chat.workspaceId,
      checkpoint: match ? { ...match } : undefined,
    };
  });
  if (found && found.workspaceId !== targetWorkspace.id) {
    const blocked = {
      allowed: false,
      reason: "unverifiable_isolation" as const,
      message:
        "Rollback is blocked because this chat is no longer bound to the selected workspace. View the turn diff or copy a reverse patch instead.",
      alternatives: ["view_diff" as const, "copy_reverse_patch" as const],
    };
    return {
      ok: false,
      chatId: input.chatId,
      turnId: input.turnId,
      blocked,
      error: blocked.message,
    };
  }

  const checkpoint = found?.checkpoint;
  if (!checkpoint) {
    return {
      ok: false,
      chatId: input.chatId,
      turnId: input.turnId,
      error: "No Git checkpoint was recorded for this turn.",
    };
  }

  if (deps.safety.isChatBusy(input.chatId)) {
    const blocked = {
      allowed: false,
      reason: "active_generation" as const,
      message:
        "Cannot roll back while this chat is actively generating. Stop or wait for the current turn to finish first.",
      conflictingChatIds: [input.chatId],
      alternatives: ["view_diff" as const, "copy_reverse_patch" as const],
    };
    return {
      ok: false,
      chatId: input.chatId,
      turnId: input.turnId,
      blocked,
      error: blocked.message,
    };
  }

  const restoreResult = await gitRestoreTurnCheckpoint(folderPath, checkpoint.preRef, {
    expectedPostRef: checkpoint.postRef,
    expectedPostHead: checkpoint.postHead,
    signal,
  });
  if (!restoreResult.restored) {
    const blocked = {
      allowed: false,
      reason: "worktree_diverged" as const,
      message:
        "Rollback is blocked because files or HEAD changed after this turn finished. View the turn diff or copy a reverse patch instead.",
      alternatives: ["view_diff" as const, "copy_reverse_patch" as const],
    };
    return {
      ok: false,
      chatId: input.chatId,
      turnId: input.turnId,
      blocked,
      error: blocked.message,
    };
  }

  const rolledBackAt = Date.now();
  await deps.chatStore.markTurnCheckpointRolledBack(input.chatId, input.turnId, rolledBackAt);
  return {
    ok: true,
    chatId: input.chatId,
    turnId: input.turnId,
    restoredRef: checkpoint.preRef,
    rolledBackAt,
  };
}

/** Best-effort cleanup of `refs/aiden/checkpoints/<chatId>/` when a chat is deleted. */
export async function pruneDeletedChatCheckpoints(
  folderPath: string | undefined,
  chatId: string,
  onWarn?: (message: string, error: unknown) => void,
): Promise<void> {
  if (!folderPath) return;
  try {
    await gitPruneTurnCheckpoints(folderPath, chatId, { removeAll: true });
  } catch (error) {
    onWarn?.(`Could not prune Git turn checkpoints for deleted chat ${chatId}.`, error);
  }
}
