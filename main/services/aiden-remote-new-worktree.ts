// New worktree for a phone's first message (contract revision 53).
//
// A phone has no branch menu, so the worktree starts where a desktop draft's
// would by default (`resolveWorktreeDefaults`) and is named from the message.
// It goes through the desktop's first-message coordinator with a key per
// chat, so a retry finds the worktree an earlier attempt made instead of
// making another. Every refusal is a fixed sentence: Remote errors never
// carry a path or Git's own output.

import {
  isValidBranchName,
  resolveWorktreeDefaults,
  type FirstMessageWorktreeInfo,
  type FirstMessageWorktreeRequest,
} from "../../renderer/shared/worktree-on-send.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  FirstMessageWorktreeError,
  FirstMessageWorktreeSettingsChangedError,
  type FirstMessageWorktreeRecord,
} from "./first-message-worktree.js";
import {
  InsufficientDiskSpaceError,
  WorktreeCapacityUnavailableError,
} from "./managed-worktree-capacity.js";
import type { GitBranches, Workspace } from "./types.js";
import type { WorkspaceOperationDocumentOwner } from "./workspace-operation-registry.js";

export interface AidenRemoteNewWorktreeDependencies {
  getWorkspace(workspaceId: string): Promise<Workspace | undefined>;
  branches(folderPath: string): Promise<GitBranches>;
  ensure(
    request: FirstMessageWorktreeRequest,
    seed: string,
    owner: WorkspaceOperationDocumentOwner,
  ): Promise<FirstMessageWorktreeInfo>;
  owner(deviceId: string): WorkspaceOperationDocumentOwner;
  /** The coordinator's record for a key. */
  record(key: string): Promise<FirstMessageWorktreeRecord | undefined>;
  /** Every saved workspace, to find the one a managed worktree came from (`stackOnWorktree`). */
  listWorkspaces?(): Promise<Workspace[]>;
}

/**
 * What a chat another chat started asks of its worktree (Phase 5, D5). A
 * phone's New worktree passes none of these.
 */
export interface AidenRemoteNewWorktreeOptions {
  /** The coordinator key; the phone's is `phone-chat:<chatId>`. */
  key?: string;
  /** A local or remote-tracking branch to start from instead of the default. */
  baseRef?: string;
  /** An explicit branch name instead of one named from the message. */
  branchName?: string;
  /**
   * When the chat's workspace is itself a managed worktree, make the new one
   * from the workspace it came from, starting at its branch, instead of refusing.
   */
  stackOnWorktree?: boolean;
}

/** The coordinator key for a phone chat's worktree; one worktree per chat. */
export function phoneChatWorktreeKey(chatId: string): string {
  return `phone-chat:${chatId}`;
}

function refusal(
  message: string,
  code: "git_capability_denied" | "workspace_unavailable" = "git_capability_denied",
) {
  return new AidenRemoteServiceError(code, message, 409);
}

function remoteFailure(error: unknown, baseRef: string): AidenRemoteServiceError {
  const cause = error instanceof FirstMessageWorktreeError ? error.cause : error;
  if (cause instanceof InsufficientDiskSpaceError) {
    return refusal(
      "There isn't enough free disk space on your computer for a new worktree. Free some space, then try again.",
    );
  }
  if (cause instanceof WorktreeCapacityUnavailableError) {
    return refusal(
      "Your computer couldn't check its free disk space for a new worktree. Check its storage, then try again.",
    );
  }
  if (error instanceof FirstMessageWorktreeError && error.phase === "fetching") {
    return refusal(
      `Aiden couldn't fetch ${baseRef} from its remote on your computer. Check the computer's network, then try again.`,
    );
  }
  return refusal(
    "Aiden couldn't make the worktree on your computer. Try again, or send without New worktree.",
  );
}

export function createAidenRemoteNewWorktrees(dependencies: AidenRemoteNewWorktreeDependencies) {
  return {
    /**
     * The branch of the worktree an earlier New worktree made for this chat,
     * when the chat's workspace is that worktree: the coordinator's record
     * names it and the saved workspace carries the same branch and ownership
     * token. A record still `pending` counts once its workspace was saved (the
     * last ledger write can fail after the save). Any other worktree, even a
     * managed one, is not this chat's setup.
     */
    async worktreeBranch(
      chatId: string,
      workspaceId: string,
      key = phoneChatWorktreeKey(chatId),
    ): Promise<string | undefined> {
      const record = await dependencies.record(key);
      if (!record || record.state === "failed" || record.workspaceId !== workspaceId)
        return undefined;
      const managed = (await dependencies.getWorkspace(workspaceId))?.managedWorktree;
      return managed &&
        managed.branch === record.branch &&
        managed.ownershipToken === record.ownershipToken
        ? managed.branch
        : undefined;
    },
    async create(
      deviceId: string,
      sourceWorkspaceIdInput: string,
      text: string,
      chatId: string,
      options: AidenRemoteNewWorktreeOptions = {},
    ): Promise<{ workspaceId: string; branch: string }> {
      let sourceWorkspaceId = sourceWorkspaceIdInput;
      let workspace = await dependencies.getWorkspace(sourceWorkspaceId);
      let stackedBase: string | undefined;
      if (workspace?.managedWorktree && options.stackOnWorktree) {
        // A worktree stacks from the workspace it came from, starting at its own branch.
        const managed = workspace.managedWorktree;
        const allWorkspaces = await dependencies.listWorkspaces?.();
        const byId = managed.sourceWorkspaceId
          ? (allWorkspaces?.find(
              (candidate) =>
                !candidate.managedWorktree && candidate.id === managed.sourceWorkspaceId,
            ) ?? (await dependencies.getWorkspace(managed.sourceWorkspaceId)))
          : undefined;
        const source =
          (byId && !byId.managedWorktree ? byId : undefined) ??
          allWorkspaces?.find(
            (candidate) =>
              !candidate.managedWorktree && candidate.folderPath === managed.repositoryPath,
          );
        if (!source) {
          throw refusal(
            "Aiden couldn't find the workspace this worktree came from, so it can't make another worktree from it.",
            "workspace_unavailable",
          );
        }
        if (workspace.permission === "none") {
          throw refusal(
            "This workspace has no folder access, so Aiden can't make a worktree in it.",
            "workspace_unavailable",
          );
        }
        workspace = source;
        sourceWorkspaceId = source.id;
        stackedBase = managed.branch;
      }
      if (!workspace?.folderPath || workspace.scratch) {
        throw refusal(
          "This chat's workspace has no folder, so it can't have a worktree.",
          "workspace_unavailable",
        );
      }
      if (workspace.permission === "none") {
        throw refusal(
          "This workspace has no folder access, so Aiden can't make a worktree in it.",
          "workspace_unavailable",
        );
      }
      if (workspace.managedWorktree) {
        throw refusal("This chat is already in a worktree.");
      }
      let branches: GitBranches;
      try {
        branches = await dependencies.branches(workspace.folderPath);
      } catch {
        throw refusal(
          "Aiden couldn't read this workspace's Git branches on your computer. Try again.",
        );
      }
      if (!branches.isRepo)
        throw refusal("This workspace isn't a Git repository, so it can't have a worktree.");
      const asked = options.baseRef ?? stackedBase;
      if (options.branchName !== undefined && !isValidBranchName(options.branchName)) {
        throw refusal("That branch name isn't valid in Git. Choose another, or leave it out.");
      }
      if (asked !== undefined && !isValidBranchName(asked)) {
        throw refusal("That base branch name isn't valid in Git. Choose another, or leave it out.");
      }
      // A stacked worktree starts at the local branch as it is: nothing to fetch.
      const base = resolveWorktreeDefaults(
        branches,
        asked === undefined ? {} : { baseRef: asked, fromOrigin: options.baseRef !== undefined },
      );
      if (!base) throw refusal("This repository has no commits yet, so it can't have a worktree.");
      if (asked !== undefined && base.baseRef !== asked) {
        throw refusal(
          `Aiden couldn't find the branch ${asked} in this repository. Choose an existing branch, or leave it out.`,
        );
      }
      const owner = dependencies.owner(deviceId);
      const request: FirstMessageWorktreeRequest = {
        sourceWorkspaceId,
        baseRef: base.baseRef,
        fromOrigin: base.fromOrigin,
        ...(options.branchName === undefined ? {} : { branchName: options.branchName }),
        idempotencyKey: options.key ?? phoneChatWorktreeKey(chatId),
      };
      let info: FirstMessageWorktreeInfo;
      try {
        info = await dependencies.ensure(request, text, owner);
      } catch (error) {
        if (!(error instanceof FirstMessageWorktreeSettingsChangedError))
          throw remoteFailure(error, base.baseRef);
        // The repository's default moved since an earlier attempt made this
        // chat's worktree: use that worktree rather than make a second one.
        const earlier = error.worktree;
        try {
          info = await dependencies.ensure(
            {
              ...request,
              baseRef: earlier.baseRef,
              fromOrigin: earlier.fromOrigin,
              ...(earlier.requestedBranchName === undefined
                ? {}
                : { branchName: earlier.requestedBranchName }),
            },
            text,
            owner,
          );
        } catch (retryError) {
          throw remoteFailure(retryError, earlier.baseRef);
        }
      }
      return { workspaceId: info.workspaceId, branch: info.branch };
    },
  };
}
