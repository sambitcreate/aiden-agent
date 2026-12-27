// Workspace CRUD + folder helpers (git status, reveal in Finder).

import * as fs from "node:fs/promises";
import type { IpcMainInvokeEvent, OpenDialogOptions } from "electron";
import { BrowserWindow, dialog, handleIpc, ipcMain, shell } from "../platform.js";
import { asString } from "../shared/guards.js";
import type { createWorkspaceMemoryFacts } from "../services/workspace-memory-facts.js";
import { listExternalEditors, openFolderInExternalEditor } from "../services/external-editors.js";
import {
  gitBranches,
  gitCachedRepositoryIdentity,
  gitCheckout,
  gitCommit,
  gitCompare,
  gitComparisonDiff,
  gitCreateBranch,
  gitDiff,
  gitInfo,
  gitManagedWorktreeBranchHead,
  gitManagedWorktreeDeletionPending,
  gitPush,
  gitPushCapability,
  gitReview,
  gitWorktrees,
  type GitCommitInput,
  type GitComparisonDiffInput,
  type GitDiffInput,
  type GitPushInput,
} from "../services/git.js";
import { githubCurrentPullRequest } from "../services/github/github-runtime-main.js";
import { pullRequestBranchPushed } from "../services/follow-through/follow-through-main.js";
import { workspaceGitWatcher as gitRepoWatcher } from "../services/workspace-git-watcher-main.js";
import { workspaceApplicationService } from "../services/workspace-application-service-main.js";
import {
  checkedWorkspaceFolder,
  displayWorkspaceFolder,
  missingWorktreeOptions,
  workspaceFolderPresence,
} from "../services/workspace-folder-presence.js";
import {
  workspaceFolderCheckApplies,
  type WorkspaceFolderPresenceResult,
} from "../../renderer/shared/workspace-folder-presence.js";
import {
  listWorkspaceFiles,
  readWorkspaceFile,
  WorkspaceFileError,
  writeWorkspaceFile,
} from "../services/workspace-files.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { parseWorktreeCreateParams } from "./worktree-create-params.js";
import { registerWorkspaceIntakeHandlers } from "./workspace-intake.js";
import { workspaceIntakeService } from "../services/workspace-intake-main.js";
import { workspaceEnvironmentApplicationService } from "../services/workspace-environment-application-service-main.js";
import type { WorkspaceEnvironmentDirectory } from "../services/workspace-environment-application-service.js";
import { workspaceWorktreeApplicationService } from "../services/workspace-worktree-application-service-main.js";
import {
  listChatTurnCheckpoints,
  queryTurnCheckpointDiff,
  rollbackChatTurnCheckpoint,
} from "../services/git-turn-checkpoints.js";
import type {
  GitTurnDiffInput,
  GitTurnRollbackInput,
} from "../../renderer/shared/ipc-workspace-git-contracts.js";

function asText(value: unknown, name: string): string {
  if (typeof value !== "string") throw new Error(`Expected text for "${name}".`);
  return value;
}

function asGitCommitInput(value: unknown): GitCommitInput {
  const input = (typeof value === "object" && value !== null ? value : {}) as Record<
    string,
    unknown
  >;
  const mode = input.mode;
  if (mode !== "staged" && mode !== "all") {
    throw new Error('Expected "mode" to be "staged" or "all".');
  }
  return {
    expectedSnapshot: asString(input.expectedSnapshot, "expectedSnapshot"),
    message: asText(input.message, "message"),
    mode,
  };
}

function asGitDiffInput(value: unknown): GitDiffInput {
  const input = (typeof value === "object" && value !== null ? value : {}) as Record<
    string,
    unknown
  >;
  return {
    expectedSnapshot: asString(input.expectedSnapshot, "expectedSnapshot"),
    path: asString(input.path, "path"),
  };
}

function asGitPushInput(value: unknown): GitPushInput {
  const input = (typeof value === "object" && value !== null ? value : {}) as Record<
    string,
    unknown
  >;
  if (typeof input.setUpstream !== "boolean") throw new Error('Expected boolean "setUpstream".');
  return {
    destinationBranch: asString(input.destinationBranch, "destinationBranch"),
    expectedBranch: asString(input.expectedBranch, "expectedBranch"),
    expectedHead: asString(input.expectedHead, "expectedHead"),
    expectedRemoteIdentity: asString(input.expectedRemoteIdentity, "expectedRemoteIdentity"),
    remote: asString(input.remote, "remote"),
    setUpstream: input.setUpstream,
  };
}

function asGitComparisonDiffInput(value: unknown): GitComparisonDiffInput {
  const input = (typeof value === "object" && value !== null ? value : {}) as Record<
    string,
    unknown
  >;
  return {
    expectedHead: asString(input.expectedHead, "expectedHead"),
    expectedTarget: asString(input.expectedTarget, "expectedTarget"),
    mergeBase: asString(input.mergeBase, "mergeBase"),
    path: asString(input.path, "path"),
    targetRef: asString(input.targetRef, "targetRef"),
  };
}

function asGitTurnDiffInput(value: unknown): GitTurnDiffInput {
  const input = (typeof value === "object" && value !== null ? value : {}) as Record<
    string,
    unknown
  >;
  const path = input.path === undefined ? undefined : asString(input.path, "path");
  const reverse =
    input.reverse === undefined
      ? undefined
      : typeof input.reverse === "boolean"
        ? input.reverse
        : (() => {
            throw new Error('Expected boolean "reverse".');
          })();
  const maxBytes =
    input.maxBytes === undefined
      ? undefined
      : typeof input.maxBytes === "number" && Number.isFinite(input.maxBytes)
        ? input.maxBytes
        : (() => {
            throw new Error('Expected number "maxBytes".');
          })();
  return {
    chatId: asString(input.chatId, "chatId"),
    turnId: asString(input.turnId, "turnId"),
    ...(path !== undefined ? { path } : {}),
    ...(reverse !== undefined ? { reverse } : {}),
    ...(maxBytes !== undefined ? { maxBytes } : {}),
  };
}

function asGitTurnRollbackInput(value: unknown): GitTurnRollbackInput {
  const input = (typeof value === "object" && value !== null ? value : {}) as Record<
    string,
    unknown
  >;
  return {
    chatId: asString(input.chatId, "chatId"),
    turnId: asString(input.turnId, "turnId"),
  };
}

function workspaceOwner(event: IpcMainInvokeEvent) {
  return rendererDocumentOwner(
    event,
    () => new Error("Workspace access requires the active renderer document."),
  );
}

async function withWorkspaceOperation<T>(
  event: IpcMainInvokeEvent,
  workspaceIdValue: unknown,
  operation: (resolved: WorkspaceEnvironmentDirectory, signal: AbortSignal) => Promise<T>,
  allowNoAccess = false,
): Promise<T> {
  return workspaceEnvironmentApplicationService.run(
    workspaceOwner(event),
    asString(workspaceIdValue, "workspaceId"),
    operation,
    { allowNoAccess },
  );
}

async function withOptionalWorkspaceOperation<T>(
  event: IpcMainInvokeEvent,
  workspaceIdValue: unknown,
  operation: (
    resolved: WorkspaceEnvironmentDirectory | undefined,
    signal: AbortSignal,
  ) => Promise<T>,
): Promise<T> {
  return workspaceEnvironmentApplicationService.runOptional(
    workspaceOwner(event),
    asString(workspaceIdValue, "workspaceId"),
    operation,
  );
}

/** Closes every Git metadata watcher; called once at quit. */
export function disposeWorkspaceGitWatchers(): void {
  gitRepoWatcher.dispose();
}

function observeGitRepository(resolved: WorkspaceEnvironmentDirectory | undefined): void {
  if (!resolved) return;
  void gitRepoWatcher.observe(resolved.workspace.id, resolved.folderPath);
}

type WorkspaceMemoryFacts = ReturnType<typeof createWorkspaceMemoryFacts>;

export function registerWorkspaceHandlers(): void {
  // Settings → Memory: what Aiden remembers in a workspace, and deleting a fact.
  // The facts service holds no state of its own, so it is built once. A failed
  // import clears the cache so the next call tries again.
  let memoryFactsService: Promise<WorkspaceMemoryFacts> | undefined;
  const memoryFacts = (): Promise<WorkspaceMemoryFacts> => {
    memoryFactsService ??= (async () => {
      const [{ createWorkspaceMemoryFacts }, { memoryStore }, { configStore }] = await Promise.all([
        import("../services/workspace-memory-facts.js"),
        import("../services/memory-store-main.js"),
        import("../services/config-store.js"),
      ]);
      return createWorkspaceMemoryFacts({
        getWorkspace: (id) => configStore.getWorkspace(id),
        store: memoryStore,
      });
    })().catch((error: unknown) => {
      memoryFactsService = undefined;
      throw error;
    });
    return memoryFactsService;
  };
  ipcMain.handle("workspaces:memoryFacts", async (_event, workspaceId: unknown) =>
    (await memoryFacts()).list(workspaceId),
  );
  ipcMain.handle(
    "workspaces:deleteMemoryFact",
    async (_event, workspaceId: unknown, factId: unknown) =>
      (await memoryFacts()).remove(workspaceId, factId),
  );

  ipcMain.handle("workspaces:get", async (_event, id: unknown) =>
    workspaceApplicationService.get(asString(id, "id")),
  );

  ipcMain.handle("workspaces:create", async (_event, input: unknown) =>
    workspaceApplicationService.create(input),
  );

  ipcMain.handle("workspaces:createFromFolder", async (event) => {
    const parent = BrowserWindow.fromWebContents(event.sender);
    // createDirectory adds Finder's New Folder button on macOS, so a workspace
    // can start in a folder that doesn't exist yet.
    const options: OpenDialogOptions = { properties: ["openDirectory", "createDirectory"] };
    const result = parent
      ? await dialog.showOpenDialog(parent, options)
      : await dialog.showOpenDialog(options);
    if (result.canceled || !result.filePaths[0]) return null;
    return workspaceApplicationService.createFromFolder(result.filePaths[0]);
  });

  // Workspace menu: typed paths and repository clones.
  registerWorkspaceIntakeHandlers<IpcMainInvokeEvent>({
    handle: handleIpc,
    owner: (event) => {
      const owner = workspaceOwner(event);
      return {
        key: `${owner.id}:${owner.documentId}`,
        isDestroyed: owner.isDestroyed,
        onInvalidated: owner.onInvalidated,
        send: owner.send,
      };
    },
    service: () => workspaceIntakeService,
    notifyChanged: () => ipcMain.broadcast("workspaces:changed", {}),
  });

  ipcMain.handle("workspaces:createScratch", async () =>
    workspaceApplicationService.createScratch(),
  );

  ipcMain.handle("workspaces:createNoWorkspace", async () => {
    const workspace = await workspaceApplicationService.createNoWorkspace();
    ipcMain.broadcast("workspaces:changed", {});
    return workspace;
  });

  ipcMain.handle("workspaces:update", async (_event, id: unknown, patch: unknown) =>
    workspaceApplicationService.update(asString(id, "id"), patch),
  );

  ipcMain.handle("workspaces:remove", async (_event, id: unknown) =>
    workspaceApplicationService.remove(asString(id, "id")),
  );

  ipcMain.handle("workspaces:gitInfo", async (event, workspaceId: unknown) =>
    withOptionalWorkspaceOperation(event, workspaceId, async (resolved, signal) => {
      observeGitRepository(resolved);
      return resolved ? gitInfo(resolved.folderPath, signal) : { isRepo: false };
    }),
  );

  // Credential-free repository identity for cross-machine sidebar grouping.
  // Reuses the shared Git info read, which records the identity as it goes.
  ipcMain.handle("workspaces:repositoryIdentity", async (event, workspaceId: unknown) =>
    withOptionalWorkspaceOperation(event, workspaceId, async (resolved, signal) => {
      if (!resolved) return null;
      const info = await gitInfo(resolved.folderPath, signal);
      return info.isRepo ? (gitCachedRepositoryIdentity(resolved.folderPath) ?? null) : null;
    }),
  );

  ipcMain.handle(
    "git:pullRequestStatus",
    async (event, workspaceId: unknown, interactive?: unknown) =>
      withOptionalWorkspaceOperation(event, workspaceId, async (resolved, signal) => {
        if (!resolved)
          return {
            availability: "not-repo" as const,
            message: "This workspace has no accessible folder.",
          };
        const info = await gitInfo(resolved.folderPath, signal);
        if (!info.isRepo) {
          return {
            availability: "not-repo" as const,
            message: "This workspace is not a Git repository.",
          };
        }
        if (!info.hasRemote) {
          return {
            availability: "no-pull-request" as const,
            message: "This repository has no remote to inspect for pull requests.",
          };
        }
        return githubCurrentPullRequest(
          resolved.folderPath,
          signal,
          interactive === true ? { interactive: true } : undefined,
        );
      }),
  );

  // ── Environment panel: Files + Review ────────────────────────────────
  ipcMain.handle("workspaces:files", async (event, workspaceId: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      listWorkspaceFiles(resolved.folderPath, signal),
    ),
  );

  ipcMain.handle("workspaces:readFile", async (event, workspaceId: unknown, filePath: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      readWorkspaceFile(resolved.folderPath, asString(filePath, "path"), signal),
    ),
  );

  ipcMain.handle(
    "workspaces:writeFile",
    async (
      event,
      workspaceId: unknown,
      filePath: unknown,
      content: unknown,
      expectedVersion: unknown,
    ) =>
      withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
        writeWorkspaceFile(
          resolved.folderPath,
          asString(filePath, "path"),
          asText(content, "content"),
          asString(expectedVersion, "expectedVersion"),
          signal,
        ).then(
          (document) => ({ ok: true as const, document }),
          (error: unknown) => ({
            ok: false as const,
            code: error instanceof WorkspaceFileError ? error.code : ("io_error" as const),
            message: error instanceof Error ? error.message : "Aiden could not save this file.",
          }),
        ),
      ),
  );

  ipcMain.handle("git:review", async (event, workspaceId: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) => {
      observeGitRepository(resolved);
      return gitReview(resolved.folderPath, signal);
    }),
  );

  ipcMain.handle("git:diff", async (event, workspaceId: unknown, input: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitDiff(resolved.folderPath, asGitDiffInput(input), signal),
    ),
  );

  ipcMain.handle("git:commit", async (event, workspaceId: unknown, input: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitCommit(resolved.folderPath, asGitCommitInput(input), signal),
    ),
  );

  ipcMain.handle("git:pushCapability", async (event, workspaceId: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) => {
      observeGitRepository(resolved);
      return gitPushCapability(resolved.folderPath, signal);
    }),
  );

  ipcMain.handle("git:push", async (event, workspaceId: unknown, input: unknown) => {
    const result = await withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitPush(resolved.folderPath, asGitPushInput(input), signal),
    );
    // A followed pull request on this repository may have news: read it soon.
    pullRequestBranchPushed(result.pullRequestRepository);
    return result;
  });

  ipcMain.handle("git:compare", async (event, workspaceId: unknown, targetRef: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitCompare(resolved.folderPath, asString(targetRef, "targetRef"), signal),
    ),
  );

  ipcMain.handle("git:comparisonDiff", async (event, workspaceId: unknown, input: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitComparisonDiff(resolved.folderPath, asGitComparisonDiffInput(input), signal),
    ),
  );

  ipcMain.handle("git:turnCheckpoints", async (event, workspaceId: unknown, chatId: unknown) =>
    withWorkspaceOperation(event, workspaceId, async (resolved) => {
      const { chatStore } = await import("../services/chat-store.js");
      return listChatTurnCheckpoints(
        resolved.folderPath,
        asString(chatId, "chatId"),
        chatStore,
        resolved.workspace.id,
      );
    }),
  );

  ipcMain.handle("git:turnDiff", async (event, workspaceId: unknown, input: unknown) =>
    withWorkspaceOperation(event, workspaceId, async (resolved, signal) => {
      const { chatStore } = await import("../services/chat-store.js");
      return queryTurnCheckpointDiff(
        resolved.folderPath,
        asGitTurnDiffInput(input),
        chatStore,
        signal,
        resolved.workspace.id,
      );
    }),
  );

  ipcMain.handle("git:rollbackTurn", async (event, workspaceId: unknown, input: unknown) =>
    withWorkspaceOperation(event, workspaceId, async (resolved, signal) => {
      const parsed = asGitTurnRollbackInput(input);
      const [{ chatStore }, { configStore }, { llmClient }, { backgroundSubagentMain }] =
        await Promise.all([
          import("../services/chat-store.js"),
          import("../services/config-store.js"),
          import("../services/llm-client.js"),
          import("../services/subagents/background-subagent-main.js"),
        ]);
      return rollbackChatTurnCheckpoint(
        resolved.folderPath,
        resolved.workspace,
        parsed,
        {
          chatStore,
          safety: {
            isChatBusy: (id) => llmClient.isChatBusy(id),
            listWorkspaces: () => configStore.listWorkspaces(),
            listChats: () => chatStore.list(),
            readChat: (id) => chatStore.get(id),
            listActiveSubagentRuns: async () => {
              const runs = await backgroundSubagentMain.listAllRuns();
              return runs
                .filter(
                  (run) =>
                    run.snapshot.state === "running" ||
                    run.snapshot.state === "queued" ||
                    run.snapshot.state === "starting" ||
                    run.snapshot.state === "needs_attention",
                )
                .map((run) => ({
                  runId: run.snapshot.runId,
                  chatId: run.manifest.authority.chatId,
                  workspaceId: run.manifest.authority.workspaceId,
                }));
            },
          },
        },
        signal,
      );
    }),
  );

  // ── Git branch picker ────────────────────────────────────────────────
  ipcMain.handle("git:branches", async (event, workspaceId: unknown) =>
    withOptionalWorkspaceOperation(event, workspaceId, async (resolved, signal) =>
      resolved
        ? gitBranches(resolved.folderPath, signal)
        : { isRepo: false, branches: [], remoteBranches: [], uncommitted: 0 },
    ),
  );

  ipcMain.handle("git:checkout", async (event, workspaceId: unknown, name: unknown) => {
    await withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitCheckout(resolved.folderPath, asString(name, "name"), signal),
    );
  });

  ipcMain.handle("git:createBranch", async (event, workspaceId: unknown, name: unknown) => {
    await withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitCreateBranch(resolved.folderPath, asString(name, "name"), signal),
    );
  });

  ipcMain.handle("git:worktrees", async (event, workspaceId: unknown) =>
    withWorkspaceOperation(event, workspaceId, (resolved, signal) =>
      gitWorktrees(resolved.folderPath, signal),
    ),
  );

  ipcMain.handle("git:createWorktree", async (event, workspaceId: unknown, name: unknown) => {
    const { workspaceId: sourceWorkspaceId, branch } = parseWorktreeCreateParams(workspaceId, name);
    const owner = workspaceOwner(event);
    return workspaceWorktreeApplicationService.create(owner, sourceWorkspaceId, branch);
  });

  ipcMain.handle(
    "git:deleteManagedWorktree",
    async (event, workspaceId: unknown, options: unknown) => {
      const id = asString(workspaceId, "workspaceId");
      const force =
        typeof options === "object" &&
        options !== null &&
        (options as { force?: unknown }).force === true;
      const owner = workspaceOwner(event);
      return workspaceWorktreeApplicationService.remove(owner, id, undefined, { force });
    },
  );

  // Whether the workspace's folder is still on disk, so the composer can say it
  // was moved or deleted before a send fails inside a tool.
  ipcMain.handle("workspaces:folderPresence", async (_event, workspaceId: unknown) => {
    if (typeof workspaceId !== "string" || !workspaceId)
      throw new Error("A workspace id is required.");
    const workspace = await workspaceApplicationService.get(workspaceId);
    if (!workspace || !workspaceFolderCheckApplies(workspace)) {
      return { presence: "none" } satisfies WorkspaceFolderPresenceResult;
    }
    const folder = checkedWorkspaceFolder(workspace)!;
    const presence = await workspaceFolderPresence(folder);
    const worktree =
      presence === "missing"
        ? await missingWorktreeOptions(workspace, await workspaceApplicationService.list(), {
            branchHead: gitManagedWorktreeBranchHead,
            worktrees: (repositoryPath) => gitWorktrees(repositoryPath),
            deletionPending: (managed) =>
              managed.worktreeGitDir && managed.ownershipToken
                ? gitManagedWorktreeDeletionPending(
                    managed.worktreePath,
                    managed.worktreeGitDir,
                    managed.ownershipToken,
                  )
                : Promise.resolve(false),
            folderExists: async (folder) => {
              try {
                return (await fs.lstat(folder)).isDirectory();
              } catch {
                return false;
              }
            },
          })
        : undefined;
    return {
      presence,
      folder: displayWorkspaceFolder(folder),
      ...(worktree ? { worktree } : {}),
    } satisfies WorkspaceFolderPresenceResult;
  });

  // Point a workspace whose folder is missing at another folder. The folder
  // comes only from this picker, never from renderer input.
  ipcMain.handle("workspaces:changeMissingFolder", async (event, workspaceId: unknown) => {
    const id = asString(workspaceId, "workspaceId");
    workspaceOwner(event);
    // Refuse before the picker opens: a folder that is still there, or one Aiden manages.
    const workspace = await workspaceApplicationService.assertMissingFolderReplaceable(id);
    const parent = BrowserWindow.fromWebContents(event.sender);
    const options: OpenDialogOptions = {
      title: `Choose the folder for “${workspace.name}”`,
      buttonLabel: "Use Folder",
      properties: ["openDirectory", "createDirectory"],
    };
    const result = parent
      ? await dialog.showOpenDialog(parent, options)
      : await dialog.showOpenDialog(options);
    if (result.canceled || !result.filePaths[0]) return null;
    const saved = await workspaceApplicationService.changeMissingFolder(id, result.filePaths[0]);
    ipcMain.broadcast("workspaces:changed", {});
    return saved;
  });

  // Put back a managed worktree whose folder was deleted outside Aiden.
  ipcMain.handle("workspaces:restoreDeletedWorktree", async (event, workspaceId: unknown) => {
    const id = asString(workspaceId, "workspaceId");
    const owner = workspaceOwner(event);
    return workspaceWorktreeApplicationService.restoreDeleted(owner, id);
  });

  // Reveal the workspace folder in Finder. shell.openPath opens a directory itself.
  ipcMain.handle("workspaces:openFolder", async (event, workspaceId: unknown) =>
    withWorkspaceOperation(event, workspaceId, async (resolved) => {
      const error = await shell.openPath(resolved.folderPath);
      if (error) throw new Error(`Could not open folder: ${error}`);
    }),
  );

  ipcMain.handle("workspaces:externalEditors", async (_event, forceRefresh: unknown) =>
    listExternalEditors(forceRefresh === true),
  );

  ipcMain.handle(
    "workspaces:openInEditor",
    async (event, workspaceId: unknown, editorId: unknown) =>
      withWorkspaceOperation(event, workspaceId, async (resolved) => {
        await openFolderInExternalEditor(resolved.folderPath, asString(editorId, "editorId"));
      }),
  );
}

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
registerLoadedSubsystem("workspaceGitWatchers", { disposeWorkspaceGitWatchers });
