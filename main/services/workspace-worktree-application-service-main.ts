import * as fs from "node:fs/promises";
import { ipcMain, logger } from "../platform.js";
import { configStore } from "./config-store.js";
import { ensureUserDataDir } from "./data-store.js";
import {
  gitCaptureManagedWorktreeSnapshot,
  gitCheckIgnoredPaths,
  gitCreateWorktree,
  gitDeleteManagedWorktree,
  gitDeleteManagedWorktreeSnapshotRef,
  gitFinalizeManagedWorktreeDeletion,
  gitListFiles,
  gitManagedWorktreeCheckoutBytes,
  gitManagedWorktreeDeletionPending,
  gitManagedWorktreeDirtyBytes,
  gitManagedWorktreeDirtyState,
  gitManagedWorktreeRegistered,
  gitManagedWorktreeUsable,
  gitRepositoryPaths,
  gitRestoreDeletedManagedWorktreeCheckout,
  gitRollbackWorktree,
  gitExpandManagedWorktreeIgnored,
  gitFetchWorktreeBase,
  gitInvalidateWorktreeDisplayCache,
  gitLocalBranchNames,
  gitResolveWorktreeBase,
  gitRollbackOwnedWorktree,
} from "./git.js";
import {
  checkCreateCapacity,
  checkSnapshotCapacity,
  checkWorktreeAllocation,
} from "./managed-worktree-capacity.js";
import { provisionWorktreeIncludedFiles } from "./managed-worktree-provisioner.js";
import { closeWorkspaceFollowThrough } from "./follow-through/follow-through-main.js";
import { lazyLlmLifecycleClient } from "./llm-turn-gates-main.js";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { scheduleService } from "./schedule-service.js";
import { workspaceGitWatcher } from "./workspace-git-watcher-main.js";
import { defaultWorkspaceId } from "./workspace-application-service.js";
import { workspaceEnvironmentApplicationService } from "./workspace-environment-application-service-main.js";
import { workspaceMutationGate } from "./workspace-mutation-gate.js";
import { workspaceOperationRegistry } from "./workspace-operation-registry.js";
import { createWorkspaceWorktreeApplicationService } from "./workspace-worktree-application-service.js";
import { resolveWorktreeSourceWorkspace } from "./approval-rules/source-workspace.js";
import { removeWorkspaceArtifacts } from "./workspace-artifacts/main.js";
import { designGrants } from "./design-canvas/grants-main.js";
import { designCanvasLoader } from "./design-canvas/lazy-main.js";

export const workspaceWorktreeApplicationService = createWorkspaceWorktreeApplicationService({
  environment: workspaceEnvironmentApplicationService,
  resolveRootSourceWorkspaceId: async (workspaceId) => {
    const resolved = await resolveWorktreeSourceWorkspace(workspaceId, configStore);
    return resolved.status === "resolved" ? resolved.workspaceId : undefined;
  },
  ensureWorktreeRoot: () => ensureUserDataDir("worktrees"),
  ensureSnapshotRoot: () => ensureUserDataDir("worktree-snapshots"),
  createWorktree: gitCreateWorktree,
  resolveWorktreeBase: gitResolveWorktreeBase,
  fetchWorktreeBase: gitFetchWorktreeBase,
  localBranchNames: gitLocalBranchNames,
  rollbackOwnedWorktree: gitRollbackOwnedWorktree,
  rollbackWorktree: gitRollbackWorktree,
  deleteManagedWorktree: (managed, signal, lifecycle) =>
    gitDeleteManagedWorktree(
      managed.repositoryPath,
      managed.worktreePath,
      managed.branch,
      managed.createdFromHead,
      signal,
      managed.worktreeGitDir,
      managed.ownershipToken,
      managed.worktreeDevice,
      managed.worktreeInode,
      lifecycle,
    ),
  managedWorktreeDeletionPending: (managed) =>
    gitManagedWorktreeDeletionPending(
      managed.worktreePath,
      managed.worktreeGitDir!,
      managed.ownershipToken!,
    ),
  managedWorktreeRegistered: (managed) =>
    gitManagedWorktreeRegistered(
      managed.repositoryPath,
      managed.worktreePath,
      managed.branch,
      managed.worktreeGitDir,
      managed.ownershipToken,
    ),
  managedWorktreeUsable: (managed) =>
    gitManagedWorktreeUsable(
      managed.repositoryPath,
      managed.worktreePath,
      managed.branch,
      managed.worktreeGitDir,
      managed.ownershipToken,
      managed.worktreeDevice,
      managed.worktreeInode,
    ),
  finalizeManagedWorktreeDeletion: (managed) =>
    gitFinalizeManagedWorktreeDeletion(
      managed.worktreePath,
      managed.worktreeGitDir!,
      managed.ownershipToken!,
    ),
  checkoutBytes: gitManagedWorktreeCheckoutBytes,
  checkWorktreeAllocation,
  checkCreateCapacity: async (root, estimatedBytes) => {
    await checkCreateCapacity(root, estimatedBytes);
  },
  checkSnapshotCapacity: async (root, estimatedBytes) => {
    await checkSnapshotCapacity(root, estimatedBytes);
  },
  provisionIncludedFiles: (options) =>
    provisionWorktreeIncludedFiles(
      { listFiles: gitListFiles, checkIgnored: gitCheckIgnoredPaths },
      options,
    ),
  repositoryPaths: gitRepositoryPaths,
  dirtyState: gitManagedWorktreeDirtyState,
  expandIgnoredPaths: gitExpandManagedWorktreeIgnored,
  snapshotContentBytes: gitManagedWorktreeDirtyBytes,
  captureWorktreeSnapshot: gitCaptureManagedWorktreeSnapshot,
  deleteSnapshotRef: (repositoryPath, snapshotId, expectedCommit) =>
    gitDeleteManagedWorktreeSnapshotRef(repositoryPath, snapshotId, expectedCommit),
  restoreDeletedCheckout: (managed, root, workspaceSubpath, commit, signal) =>
    gitRestoreDeletedManagedWorktreeCheckout(
      managed.repositoryPath,
      root,
      managed.worktreePath,
      managed.branch,
      managed.worktreeGitDir!,
      managed.ownershipToken!,
      workspaceSubpath,
      commit,
      signal,
    ),
  workspacePathExists: async (worktreePath) => {
    try {
      await fs.stat(worktreePath);
      return true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
      throw error;
    }
  },
  saveWorkspace: (workspace) => configStore.saveWorkspace(workspace),
  removeWorkspace: async (workspaceId) => {
    await configStore.removeWorkspace(workspaceId);
    await removeWorkspaceArtifacts(workspaceId);
    const { approvalRules } = await import("./approval-rules/store-main.js");
    await approvalRules.forgetOwner({ kind: "workspace", workspaceId }).catch((error: unknown) => {
      logger.error("workspace", "Could not remove the worktree's approval rules.", error);
    });
    const { toolApprovalRules } = await import("./tool-approval-rules-main.js");
    await toolApprovalRules.forgetWorkspace(workspaceId).catch((error: unknown) => {
      logger.error(
        "workspace",
        "Could not remove the worktree's remembered tool approval rules.",
        error,
      );
    });
    await designCanvasLoader.run(({ removeDesignCanvasWorkspace }) =>
      removeDesignCanvasWorkspace(workspaceId),
    );
  },
  designGrants,
  trackDesignOperation: (work) => designCanvasLoader.track(work),
  beginWorkspaceMutation: (workspaceId) => workspaceMutationGate.begin(workspaceId),
  workspaceIsChanging: (workspaceId) => workspaceMutationGate.isChanging(workspaceId),
  cancelWorkspaceOperations: (workspaceId, exceptSignal) =>
    workspaceOperationRegistry.cancelAndSettle(workspaceId, { exceptSignal }),
  closeWorkspaceFollowThrough,
  closeWorkspaceTerminals: async (workspaceId) => {
    const loaded = peekLoadedSubsystem("terminalService");
    if (loaded) await loaded.closeForWorkspaceAndWait(workspaceId);
  },
  closeWorkspaceGitWatcher: (workspaceId) => workspaceGitWatcher.close(workspaceId),
  cancelWorkspaceGeneration: (workspaceId) =>
    lazyLlmLifecycleClient.cancelWorkspaceAndSettle(workspaceId),
  cancelWorkspaceSchedules: (workspaceId) => scheduleService.cancelWorkspace(workspaceId),
  resumeWorkspaceSchedules: (workspaceId) => scheduleService.resumeWorkspace(workspaceId),
  createWorkspaceId: defaultWorkspaceId,
  now: Date.now,
  notifyChanged: (createdWorkspace) =>
    ipcMain.broadcast(
      "workspaces:changed",
      createdWorkspace ? { kind: "created", workspace: createdWorkspace } : {},
    ),
  logError: (area, message, error) => logger.error(area, message, error),
  // WorktreeSetup hooks: the source workspace's, run in the new worktree.
  onWorktreeCreated: async (event) => {
    const { runWorktreeSetupHooksWithResult } = await import("./agent-surface-hooks.js");
    const { notices, ranHooks } = await runWorktreeSetupHooksWithResult({
      sourceFolderPath: event.sourceFolderPath,
      sourceRoot: event.sourceRoot,
      worktreePath: event.worktreePath,
      workspacePath: event.workspacePath,
      workspaceId: event.workspace.id,
      branch: event.branch,
    });
    if (ranHooks.length > 0) {
      await gitInvalidateWorktreeDisplayCache(event.worktreePath);
    }
    for (const notice of notices) logger.warn("hooks", notice);
  },
});
