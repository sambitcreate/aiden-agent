// Shared-checkout isolation guard for per-turn Git checkpoint rollback.
// Fails closed whenever checkout isolation cannot be proven or when another
// active chat, child chat with edits, or running subagent shares the resolved
// workspace path.

import * as fs from "node:fs/promises";
import * as path from "node:path";
import type {
  CheckpointRestoreAlternative,
  CheckpointRestoreSafetyResult,
  Workspace,
} from "../../renderer/shared/ipc-workspace-git-contracts.js";
import type { Chat, ChatMeta } from "./types.js";

const SAFE_ALTERNATIVES: CheckpointRestoreAlternative[] = ["view_diff", "copy_reverse_patch"];

export interface CheckpointRestoreSafetyChatCandidate {
  id: string;
  workspaceId?: string;
  resolvedPath?: string;
  isActive: boolean;
  isChildChat: boolean;
  hasEdits: boolean;
}

export interface CheckpointRestoreSafetySubagentCandidate {
  runId: string;
  chatId: string;
  workspaceId?: string;
  resolvedPath?: string;
  isRunning: boolean;
}

export interface CheckpointRestoreSafetyInput {
  targetChatId: string;
  targetChatBusy: boolean;
  isManagedWorktree: boolean;
  targetResolvedPath: string | null;
  otherChats: readonly CheckpointRestoreSafetyChatCandidate[];
  subagents: readonly CheckpointRestoreSafetySubagentCandidate[];
}

function normalizeComparablePath(value: string): string {
  const normalized = path.resolve(value);
  return process.platform === "darwin" || process.platform === "win32"
    ? normalized.toLowerCase()
    : normalized;
}

function pathsShareCheckout(a: string, b: string): boolean {
  const left = normalizeComparablePath(a);
  const right = normalizeComparablePath(b);
  if (left === right) return true;
  return left.startsWith(`${right}${path.sep}`) || right.startsWith(`${left}${path.sep}`);
}

/**
 * Pure isolation guard modeled on t3code's `isCheckpointRestoreIsolated`.
 * Fails closed unless the target workspace is an isolated managed worktree
 * with no active generation in the target chat and no other active chat,
 * child chat with edits, or running subagent sharing the resolved checkout.
 */
export function evaluateCheckpointRestoreSafety(
  input: CheckpointRestoreSafetyInput,
): CheckpointRestoreSafetyResult {
  if (input.targetChatBusy) {
    return {
      allowed: false,
      reason: "active_generation",
      message:
        "Cannot roll back while this chat is actively generating. Stop or wait for the current turn to finish first.",
      conflictingChatIds: [input.targetChatId],
      alternatives: [...SAFE_ALTERNATIVES],
    };
  }

  if (!input.isManagedWorktree) {
    return {
      allowed: false,
      reason: "not_managed_worktree",
      message:
        "Rollback is only allowed in an isolated managed worktree so shared repository checkouts are never overwritten. View the turn diff or copy a reverse patch instead.",
      alternatives: [...SAFE_ALTERNATIVES],
    };
  }

  if (!input.targetResolvedPath || !path.isAbsolute(input.targetResolvedPath)) {
    return {
      allowed: false,
      reason: "unverifiable_isolation",
      message:
        "Aiden could not verify workspace path isolation for this checkout. Rollback was blocked to protect your files; view the turn diff or copy a reverse patch instead.",
      alternatives: [...SAFE_ALTERNATIVES],
    };
  }

  const runningSubagents = input.subagents.filter(
    (subagent) =>
      subagent.isRunning &&
      (!subagent.resolvedPath ||
        pathsShareCheckout(input.targetResolvedPath!, subagent.resolvedPath)),
  );
  if (runningSubagents.length > 0) {
    return {
      allowed: false,
      reason: "running_subagent",
      message:
        "Rollback is blocked because a running subagent shares this worktree. Wait for the subagent to finish, or view the turn diff / copy a reverse patch instead.",
      conflictingSubagentRunIds: runningSubagents.map((entry) => entry.runId),
      alternatives: [...SAFE_ALTERNATIVES],
    };
  }

  const conflictingChildChats = input.otherChats.filter(
    (chat) =>
      chat.id !== input.targetChatId &&
      chat.isChildChat &&
      chat.hasEdits &&
      (!chat.resolvedPath || pathsShareCheckout(input.targetResolvedPath!, chat.resolvedPath)),
  );
  if (conflictingChildChats.length > 0) {
    return {
      allowed: false,
      reason: "child_chat_with_edits",
      message:
        "Rollback is blocked because a child chat with recorded edits shares this worktree. View the turn diff or copy a reverse patch instead.",
      conflictingChatIds: conflictingChildChats.map((entry) => entry.id),
      alternatives: [...SAFE_ALTERNATIVES],
    };
  }

  const conflictingActiveChats = input.otherChats.filter(
    (chat) =>
      chat.id !== input.targetChatId &&
      chat.isActive &&
      (!chat.resolvedPath || pathsShareCheckout(input.targetResolvedPath!, chat.resolvedPath)),
  );
  if (conflictingActiveChats.length > 0) {
    return {
      allowed: false,
      reason: "shared_active_chat",
      message:
        "Rollback is blocked because another active chat shares this worktree checkout. View the turn diff or copy a reverse patch instead.",
      conflictingChatIds: conflictingActiveChats.map((entry) => entry.id),
      alternatives: [...SAFE_ALTERNATIVES],
    };
  }

  return { allowed: true };
}

export async function resolveCanonicalCheckoutPath(
  folderPath: string | undefined,
): Promise<string | null> {
  if (!folderPath || !path.isAbsolute(folderPath)) return null;
  try {
    return await fs.realpath(folderPath);
  } catch {
    return null;
  }
}

export interface RuntimeCheckpointRestoreSafetyDeps {
  targetChatId: string;
  targetWorkspace: Workspace;
  isChatBusy: (chatId: string) => boolean;
  listWorkspaces: () => Promise<readonly Workspace[]>;
  listChats: () => Promise<readonly ChatMeta[]>;
  readChat: (chatId: string) => Promise<Chat | null>;
  listActiveSubagentRuns: () =>
    | Promise<
        ReadonlyArray<{
          runId: string;
          chatId: string;
          workspaceId?: string;
        }>
      >
    | ReadonlyArray<{
        runId: string;
        chatId: string;
        workspaceId?: string;
      }>;
}

/**
 * Runtime isolation check for `git:rollbackTurn`. Resolves canonical paths
 * across workspaces, chats, child chats, and active subagent runs, failing
 * closed if any state cannot be verified.
 */
export async function checkTurnRollbackSafety(
  deps: RuntimeCheckpointRestoreSafetyDeps,
): Promise<CheckpointRestoreSafetyResult> {
  const targetChatBusy = deps.isChatBusy(deps.targetChatId);
  if (targetChatBusy) {
    return evaluateCheckpointRestoreSafety({
      targetChatId: deps.targetChatId,
      targetChatBusy: true,
      isManagedWorktree: Boolean(deps.targetWorkspace.managedWorktree),
      targetResolvedPath: null,
      otherChats: [],
      subagents: [],
    });
  }

  const isManagedWorktree = Boolean(deps.targetWorkspace.managedWorktree);
  if (!isManagedWorktree) {
    return evaluateCheckpointRestoreSafety({
      targetChatId: deps.targetChatId,
      targetChatBusy: false,
      isManagedWorktree: false,
      targetResolvedPath: null,
      otherChats: [],
      subagents: [],
    });
  }

  const targetResolvedPath = await resolveCanonicalCheckoutPath(
    deps.targetWorkspace.managedWorktree?.worktreePath ?? deps.targetWorkspace.folderPath,
  );
  if (!targetResolvedPath) {
    return evaluateCheckpointRestoreSafety({
      targetChatId: deps.targetChatId,
      targetChatBusy: false,
      isManagedWorktree: true,
      targetResolvedPath: null,
      otherChats: [],
      subagents: [],
    });
  }

  try {
    const [workspaces, chats] = await Promise.all([deps.listWorkspaces(), deps.listChats()]);
    const workspacePathById = new Map<string, string | null>();
    await Promise.all(
      workspaces.map(async (workspace) => {
        const candidatePath = workspace.managedWorktree?.worktreePath ?? workspace.folderPath;
        workspacePathById.set(workspace.id, await resolveCanonicalCheckoutPath(candidatePath));
      }),
    );

    const otherChats: CheckpointRestoreSafetyChatCandidate[] = [];
    for (const meta of chats) {
      if (meta.id === deps.targetChatId) continue;
      if (meta.owner && !deps.isChatBusy(meta.id)) continue;
      const wsId = meta.workspaceId;
      if (!wsId) continue;
      const resolvedPath = workspacePathById.get(wsId) ?? undefined;
      if (resolvedPath && !pathsShareCheckout(targetResolvedPath, resolvedPath)) continue;

      const isChildChat = Boolean(meta.startedBy);
      const isBusy = deps.isChatBusy(meta.id);
      let hasEdits = false;
      if (isChildChat) {
        const fullChild = await deps.readChat(meta.id);
        hasEdits =
          fullChild?.messages.some(
            (message) =>
              message.role === "assistant" && message.turnCheckpoint?.hasChanges === true,
          ) ?? false;
      }
      // Any other non-ephemeral chat bound to the same checkout is treated as
      // sharing the checkout; if it is generating or has recorded edits or is
      // active in the workspace, fail closed.
      const sharesCheckoutAsActiveChat = isBusy || !meta.ephemeral;
      otherChats.push({
        id: meta.id,
        workspaceId: wsId,
        resolvedPath,
        isActive: sharesCheckoutAsActiveChat,
        isChildChat,
        hasEdits: hasEdits || isBusy,
      });
    }

    const activeSubagents = await deps.listActiveSubagentRuns();
    const subagents: CheckpointRestoreSafetySubagentCandidate[] = activeSubagents.map((run) => ({
      runId: run.runId,
      chatId: run.chatId,
      workspaceId: run.workspaceId,
      resolvedPath: run.workspaceId
        ? (workspacePathById.get(run.workspaceId) ?? undefined)
        : undefined,
      isRunning: true,
    }));

    return evaluateCheckpointRestoreSafety({
      targetChatId: deps.targetChatId,
      targetChatBusy: false,
      isManagedWorktree: true,
      targetResolvedPath,
      otherChats,
      subagents,
    });
  } catch {
    return {
      allowed: false,
      reason: "unverifiable_isolation",
      message:
        "Aiden could not verify whether other chats or subagents share this worktree. Rollback was blocked to protect your files.",
      alternatives: [...SAFE_ALTERNATIVES],
    };
  }
}
