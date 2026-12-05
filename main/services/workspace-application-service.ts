import * as path from "node:path";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import { reportApprovalModeChanged } from "./approval-gate/approval-analytics.js";
import {
  applyWorkspaceApprovalChange,
  parseWorkspaceApprovalChange,
  type MacGrantClass,
} from "../../renderer/shared/approval-mode.js";
import { workspaceWithMacGrant } from "./approval-gate/run-approval.js";
import type { configStore } from "./config-store.js";
import type { llmClient } from "./llm-client.js";
import type { scheduleService } from "./schedule-service.js";
import type { createScratchWorkspaceDirectory } from "./scratch-workspace.js";
import type { terminalService } from "./terminal.js";
import type { Workspace, WorkspacePermission } from "./types.js";
import type {
  FinishWorkspaceFollowThrough,
  workspaceMutationGate,
} from "./workspace-mutation-gate.js";
import type { workspaceOperationRegistry } from "./workspace-operation-registry.js";
import { assertWorkspaceRecordRemovalAllowed } from "./workspace-record-removal.js";
import { withWorkspaceScheduleRestoration } from "./workspace-schedule-restoration.js";
import {
  normalizeDisabledMcpServerIds,
  normalizeDisabledSkills,
} from "./workspace-capabilities.js";

const PERMISSIONS: readonly WorkspacePermission[] = ["full", "ask", "none"];

/** Every install's first workspace. Without a folder it becomes the shared No workspace home. */
export const DEFAULT_WORKSPACE_ID = "default";
export const NO_WORKSPACE_NAME = "No workspace";

function nonEmptyString(value: unknown, name: string): string {
  if (typeof value !== "string" || value.length === 0) {
    throw new Error(`Expected non-empty string for "${name}".`);
  }
  return value;
}

/** The approval fields a concurrent Mac grant may change under an update. */
function approvalFieldsOf(workspace: Workspace | undefined): string {
  return JSON.stringify([
    workspace?.permission,
    workspace?.approvalMode ?? null,
    workspace?.macGrants ?? null,
  ]);
}

class StaleWorkspaceGrant extends Error {}

function defaultWorkspaceId(): string {
  return `w-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

export interface WorkspaceApplicationDependencies {
  onChanged?(): void;
  configStore: Pick<
    typeof configStore,
    "listWorkspaces" | "getWorkspace" | "saveWorkspace" | "removeWorkspace"
  >;
  llmClient: Pick<typeof llmClient, "cancelWorkspaceAndSettle">;
  scheduleService: Pick<typeof scheduleService, "cancelWorkspace" | "resumeWorkspace">;
  terminalService: Pick<typeof terminalService, "closeForWorkspace">;
  browserService?: { closeForWorkspace(workspaceId: string): void };
  /** Closes the workspace's Git metadata watcher; a later display read re-observes. */
  gitWatcher?: { close(workspaceId: string): void };
  /** Stops background jobs and goal checks that run in the workspace folder. */
  followThrough?: {
    closeForWorkspace(workspaceId: string): Promise<FinishWorkspaceFollowThrough | void>;
  };
  /** Drops the workspace's artifacts once its record is gone. */
  workspaceArtifacts?: { removeWorkspace(workspaceId: string): Promise<void> };
  /** Drops the workspace's own rules on the rules page once its record is gone. */
  approvalRules?: { forgetWorkspace(workspaceId: string): Promise<void> };
  /** Drops remembered workspace tool approvals bound to the workspace's folder incarnation. */
  toolApprovalRules?: { forgetWorkspace(workspaceId: string): Promise<number | void> };
  /** Ends aiden-design grants that serve the removed workspace's folder. */
  designGrants?: { revokeRoot(workspaceRoot: string): void };
  /** Deletes the workspace's design canvas and its chats' views of it once its record is gone, or drops live-app state when its folder changes. */
  designCanvas?: {
    removeWorkspace(workspaceId: string, folderPath?: string): Promise<void>;
    forgetWorkspaceApps?(workspaceId: string, folderPath?: string): Promise<void>;
  };
  /** Tracks workspace removals from admission through settlement so shutdown waits before flushing design views. */
  trackDesignOperation?<T>(work: () => Promise<T>): Promise<T>;
  workspaceMutationGate: Pick<typeof workspaceMutationGate, "begin">;
  workspaceOperationRegistry: Pick<typeof workspaceOperationRegistry, "cancelAndSettle">;
  createScratchWorkspaceDirectory: typeof createScratchWorkspaceDirectory;
  realpath(value: string): Promise<string>;
  stat(value: string): Promise<{
    isDirectory(): boolean;
    dev?: number | bigint;
    ino?: number | bigint;
  }>;
  removeEmptyDirectory(value: string): Promise<void>;
  /** The hidden folders behind "No workspace" chats. */
  noWorkspace?: {
    /** Makes a new, uniquely named folder in Aiden's app-data `chat-folders/`. */
    createDirectory(): Promise<{ folderPath: string }>;
    /** Workspace ids that still own at least one chat. */
    workspaceIdsWithChats(): Promise<ReadonlySet<string>>;
    /** The ids of the chats saved in one workspace. */
    chatIdsIn(workspaceId: string): Promise<readonly string[]>;
    /** Moves a released folder to the Trash. */
    trash(folderPath: string): Promise<void>;
  };
  /** Whether the workspace's folder is checked and gone; see `workspaceFolderMissing`. */
  folderMissing?(workspace: Workspace): Promise<boolean>;
  /**
   * After a missing folder was replaced: the workspace's chats drop state
   * bound to the old folder and learn where they run now. Best effort.
   */
  afterFolderChanged?(workspace: Workspace, previousFolderPath: string): Promise<void>;
  /**
   * Workspace memory is scoped by a hash of the folder path (shared with the
   * CLI), so a replaced folder moves its facts and index to the new scope.
   * Durably record that the workspace's memory must follow it to a new
   * folder, before the record is saved. Throws when that cannot be recorded.
   * The returned finish moves the memory once the save lands (and never
   * throws), or forgets the intent when it does not.
   */
  beginFolderMemoryMove?(
    workspaceId: string,
    previousFolderPath: string,
    nextFolderPath: string,
  ): Promise<{ finish(saved: boolean): Promise<void> }>;
  createId(): string;
  now(): number;
  logError(area: string, message: string, error: unknown): void;
}

/** A private folder cannot be assigned to another chat until this operation settles. */
export interface WorkspaceChatAssignment {
  workspaceId: string;
  release(): void;
}

export interface WorkspaceApplicationMutationOptions {
  assertCurrent?: (workspace: Workspace) => void;
  beforeSave?: (workspace: Workspace | undefined) => void | Promise<void>;
}

export interface WorkspaceFolderCreationOptions {
  /** Added by a typed path or a clone rather than the folder picker; for usage data. */
  fromPath?: boolean;
  assertCurrent?: (identity: {
    canonicalPath: string;
    filesystemDevice?: string;
    filesystemInode?: string;
  }) => Promise<void> | void;
}

export function createWorkspaceApplicationService(deps: WorkspaceApplicationDependencies) {
  let folderCreationTail: Promise<void> = Promise.resolve();
  let assignmentTail: Promise<unknown> = Promise.resolve();
  const assignedPrivateWorkspaces = new Set<string>();

  const serializeFolderCreation = <T>(operation: () => Promise<T>): Promise<T> => {
    const result = folderCreationTail.then(operation, operation);
    folderCreationTail = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  };

  const saveFolderWorkspace = async (
    folderPath: string,
    permission: WorkspacePermission,
    name?: string,
    options: WorkspaceFolderCreationOptions = {},
  ): Promise<Workspace> => {
    return serializeFolderCreation(async () => {
      const canonicalPath = await deps.realpath(folderPath);
      const identity = await deps.stat(canonicalPath);
      if (!identity.isDirectory()) {
        throw new Error("Choose a folder for this workspace.");
      }
      await options.assertCurrent?.({
        canonicalPath,
        ...(identity.dev === undefined ? {} : { filesystemDevice: String(identity.dev) }),
        ...(identity.ino === undefined ? {} : { filesystemInode: String(identity.ino) }),
      });
      const existing = await deps.configStore.listWorkspaces();
      if (existing.some((workspace) => workspace.folderPath === canonicalPath)) {
        throw new Error("That folder is already registered as an Aiden workspace.");
      }
      const now = deps.now();
      const saved = await deps.configStore.saveWorkspace(
        {
          id: deps.createId(),
          name: name?.trim() || path.basename(canonicalPath) || "Workspace",
          folderPath: canonicalPath,
          permission,
          createdAt: now,
          updatedAt: now,
        },
        options.assertCurrent
          ? async () => {
              // Revalidate after list/save admission awaits, inside the storage mutation.
              const currentPath = await deps.realpath(folderPath);
              const current = await deps.stat(currentPath);
              if (!current.isDirectory() || currentPath !== canonicalPath)
                throw new Error("The workspace folder changed before registration.");
              await options.assertCurrent!({
                canonicalPath: currentPath,
                ...(current.dev === undefined ? {} : { filesystemDevice: String(current.dev) }),
                ...(current.ino === undefined ? {} : { filesystemInode: String(current.ino) }),
              });
            }
          : undefined,
      );
      reportAnalyticsEvent("workspace_added", { kind: options.fromPath ? "path" : "folder" });
      return saved;
    });
  };

  const requireNoWorkspace = () => {
    if (!deps.noWorkspace) throw new Error("No workspace chats are unavailable.");
    return deps.noWorkspace;
  };

  /** Removes the record first so nothing can start in the folder, then clears the folder away. */
  const releaseNoWorkspace = async (workspace: Workspace) => {
    try {
      await service.remove(workspace.id, {
        assertCurrent: (current) => {
          if (!current.noWorkspace)
            throw new Error("Only a No workspace folder is released with its chat.");
        },
      });
    } catch (error) {
      deps.logError("workspace", "Could not release a No workspace record.", error);
      return;
    }
    const folderPath = workspace.folderPath;
    if (!folderPath) return;
    try {
      await deps.removeEmptyDirectory(folderPath);
    } catch {
      await deps.noWorkspace?.trash(folderPath).catch((error: unknown) => {
        deps.logError(
          "workspace",
          "Could not move a released No workspace folder to the Trash.",
          error,
        );
      });
    }
  };

  const service = {
    list() {
      return deps.configStore.listWorkspaces();
    },

    async get(workspaceId: string) {
      return (await deps.configStore.getWorkspace(workspaceId)) ?? null;
    },

    create(input: unknown) {
      const fields = (typeof input === "object" && input !== null ? input : {}) as Record<
        string,
        unknown
      >;
      if ("folderPath" in fields) {
        throw new Error("Choose workspace folders through Aiden's folder picker.");
      }
      const name = (typeof fields.name === "string" && fields.name.trim()) || "Workspace";
      const permission = PERMISSIONS.includes(fields.permission as WorkspacePermission)
        ? (fields.permission as WorkspacePermission)
        : "ask";
      const now = deps.now();
      return deps.configStore
        .saveWorkspace({
          id: deps.createId(),
          name,
          permission,
          createdAt: now,
          updatedAt: now,
        })
        .then((saved) => {
          reportAnalyticsEvent("workspace_added", { kind: "folder" });
          return saved;
        });
    },

    createFromFolder(
      folderPath: string,
      name?: string,
      options: WorkspaceFolderCreationOptions = {},
    ) {
      return saveFolderWorkspace(nonEmptyString(folderPath, "folderPath"), "ask", name, options);
    },

    async createScratch() {
      const scratch = await deps.createScratchWorkspaceDirectory();
      const now = deps.now();
      const workspace: Workspace = {
        id: deps.createId(),
        name: scratch.name,
        folderPath: scratch.folderPath,
        permission: "ask",
        scratch: true,
        createdAt: now,
        updatedAt: now,
      };
      try {
        const saved = await deps.configStore.saveWorkspace(workspace);
        reportAnalyticsEvent("workspace_added", { kind: "scratch" });
        return saved;
      } catch (error) {
        await deps.removeEmptyDirectory(scratch.folderPath).catch(() => undefined);
        throw error;
      }
    },

    /**
     * A fresh hidden workspace for one "No workspace" chat. It runs in its own
     * folder with global settings, so files, skills and Git work without a project.
     */
    async createNoWorkspace() {
      const noWorkspace = requireNoWorkspace();
      return serializeFolderCreation(async () => {
        const { folderPath } = await noWorkspace.createDirectory();
        const now = deps.now();
        try {
          return await deps.configStore.saveWorkspace({
            id: deps.createId(),
            name: NO_WORKSPACE_NAME,
            folderPath,
            permission: "ask",
            noWorkspace: true,
            createdAt: now,
            updatedAt: now,
          });
        } catch (error) {
          await deps.removeEmptyDirectory(folderPath).catch(() => undefined);
          throw error;
        }
      });
    },

    /**
     * Startup, before any renderer or draft exists: the folderless default
     * workspace becomes the No workspace home of the chats already in it, and
     * hidden workspaces left without a chat (an abandoned draft) are released.
     */
    async prepareNoWorkspaceChats() {
      const noWorkspace = requireNoWorkspace();
      const workspaces = await deps.configStore.listWorkspaces();
      const legacy = workspaces.find((workspace) => workspace.id === DEFAULT_WORKSPACE_ID);
      if (legacy && !legacy.folderPath && !legacy.noWorkspace && !legacy.managedWorktree) {
        await serializeFolderCreation(async () => {
          const { folderPath } = await noWorkspace.createDirectory();
          try {
            await deps.configStore.saveWorkspace(
              { ...legacy, name: NO_WORKSPACE_NAME, folderPath, noWorkspace: true },
              (current) => {
                if (!current || current.folderPath || current.noWorkspace) {
                  throw new Error("The default workspace changed while Aiden was preparing it.");
                }
              },
            );
          } catch (error) {
            await deps.removeEmptyDirectory(folderPath).catch(() => undefined);
            throw error;
          }
        });
      }
      const owners = await noWorkspace.workspaceIdsWithChats();
      for (const workspace of workspaces) {
        if (
          !workspace.noWorkspace ||
          workspace.id === DEFAULT_WORKSPACE_ID ||
          owners.has(workspace.id)
        )
          continue;
        await releaseNoWorkspace(workspace);
      }
    },

    /**
     * A paired device's new chat aimed at a hidden No workspace that already
     * holds another chat gets a fresh one, so each chat keeps its own folder.
     * A hidden record that is gone (its last chat was deleted, so it was
     * released) also gets a fresh one: the device asked for No workspace and
     * still lists the old record as the group's home. Returns the workspace
     * to use; any other workspace is unchanged. Hold the reservation through
     * commit and failure cleanup, then release it. Unknown outcomes stay held
     * until restart reconciles the chat store.
     */
    reserveNoWorkspaceChat(workspaceId: string): Promise<WorkspaceChatAssignment> {
      const reserve = async (): Promise<WorkspaceChatAssignment> => {
        const workspace = await deps.configStore.getWorkspace(workspaceId);
        if (!deps.noWorkspace || (workspace && !workspace.noWorkspace)) {
          return { workspaceId, release: () => undefined };
        }
        const available =
          workspace &&
          !assignedPrivateWorkspaces.has(workspaceId) &&
          (await deps.noWorkspace.chatIdsIn(workspaceId)).length === 0;
        const target = available ? workspaceId : (await service.createNoWorkspace()).id;
        assignedPrivateWorkspaces.add(target);
        let released = false;
        return {
          workspaceId: target,
          release: () => {
            if (released) return;
            released = true;
            assignedPrivateWorkspaces.delete(target);
          },
        };
      };
      // Separate from folder creation: reservation may need to create a folder.
      const result = assignmentTail.then(reserve, reserve);
      assignmentTail = result.catch(() => undefined);
      return result;
    },

    /**
     * A fresh hidden No workspace held for one chat that is about to move into
     * it. Until `release`, a paired device's new chat aimed at it (it is empty,
     * so it is listed) gets a fresh one of its own instead of sharing this
     * folder. Release after the move commits or fails.
     */
    reserveNewNoWorkspace(): Promise<{ workspace: Workspace; release(): void }> {
      const reserve = async () => {
        const workspace = await service.createNoWorkspace();
        assignedPrivateWorkspaces.add(workspace.id);
        let released = false;
        return {
          workspace,
          release: () => {
            if (released) return;
            released = true;
            assignedPrivateWorkspaces.delete(workspace.id);
          },
        };
      };
      const result = assignmentTail.then(reserve, reserve);
      assignmentTail = result.catch(() => undefined);
      return result;
    },

    /** After a chat is deleted: its hidden No workspace folder goes too once no chat uses it. */
    async releaseNoWorkspaceAfterChat(workspaceId: string) {
      if (!deps.noWorkspace || workspaceId === DEFAULT_WORKSPACE_ID) return;
      const workspace = await deps.configStore.getWorkspace(workspaceId);
      if (!workspace?.noWorkspace) return;
      if ((await deps.noWorkspace.workspaceIdsWithChats()).has(workspaceId)) return;
      await releaseNoWorkspace(workspace);
    },

    async update(
      workspaceId: string,
      patch: unknown,
      options: WorkspaceApplicationMutationOptions = {},
    ) {
      const id = nonEmptyString(workspaceId, "id");
      const finishMutation = deps.workspaceMutationGate.begin(id);
      const followThroughChange: {
        finish?: FinishWorkspaceFollowThrough | void;
        committed: boolean;
      } = { committed: false };
      try {
        await deps.workspaceOperationRegistry.cancelAndSettle(id);
        const existing = await deps.configStore.getWorkspace(id);
        if (!existing) throw new Error(`Workspace ${id} not found.`);
        options.assertCurrent?.(existing);
        const fields = (typeof patch === "object" && patch !== null ? patch : {}) as Record<
          string,
          unknown
        >;
        if ("folderPath" in fields) {
          throw new Error("Workspace folders cannot be changed from renderer input.");
        }
        let next: Workspace = {
          ...existing,
          name:
            typeof fields.name === "string" && fields.name.trim()
              ? fields.name.trim()
              : existing.name,
          permission: PERMISSIONS.includes(fields.permission as WorkspacePermission)
            ? (fields.permission as WorkspacePermission)
            : existing.permission,
          memoryEnabled:
            typeof fields.memoryEnabled === "boolean"
              ? fields.memoryEnabled
              : existing.memoryEnabled,
          // Off-lists apply from the next message, so they never stop a reply.
          disabledSkills:
            "disabledSkills" in fields
              ? normalizeDisabledSkills(fields.disabledSkills)
              : existing.disabledSkills,
          disabledMcpServerIds:
            "disabledMcpServerIds" in fields
              ? normalizeDisabledMcpServerIds(fields.disabledMcpServerIds)
              : existing.disabledMcpServerIds,
        };
        if (!next.disabledSkills) delete next.disabledSkills;
        if (!next.disabledMcpServerIds) delete next.disabledMcpServerIds;
        const approvalChange = parseWorkspaceApprovalChange(fields);
        if (fields.permission === "full") {
          // An older client choosing Full: the legacy reading (Never ask with
          // shell and files allowed) applies, so drop any own mode or grants.
          delete next.approvalMode;
          delete next.macGrants;
        } else if (approvalChange) {
          next = applyWorkspaceApprovalChange(next, approvalChange);
        }
        const reportModeChange = () =>
          reportApprovalModeChanged("workspace", existing.approvalMode, next.approvalMode);
        // A Mac card answered "Allow in this workspace" after this update read
        // the workspace: refuse rather than save over the new grant.
        const beforeSave = async (current: Workspace | undefined) => {
          if (current && approvalFieldsOf(current) !== approvalFieldsOf(existing)) {
            throw new Error("This workspace's approvals changed while saving. Try again.");
          }
          await options.beforeSave?.(current);
        };
        const authorityChanged =
          next.permission !== existing.permission || next.memoryEnabled !== existing.memoryEnabled;
        if (!authorityChanged) {
          const saved = await deps.configStore.saveWorkspace(next, beforeSave);
          deps.onChanged?.();
          reportModeChange();
          return saved;
        }
        return await withWorkspaceScheduleRestoration(
          {
            restoreOnExit: existing.permission !== "none",
            resume: () => deps.scheduleService.resumeWorkspace(existing.id),
            onResumeError: (error) => {
              deps.logError(
                "schedule",
                "Could not restore scheduled tasks after workspace update failed.",
                error,
              );
            },
          },
          async ({ ensureResumedOnExit, keepPaused }) => {
            deps.terminalService.closeForWorkspace(existing.id);
            deps.browserService?.closeForWorkspace(existing.id);
            await deps.llmClient.cancelWorkspaceAndSettle(existing.id);
            if (next.permission !== existing.permission)
              followThroughChange.finish = await deps.followThrough?.closeForWorkspace(existing.id);
            await deps.scheduleService.cancelWorkspace(existing.id);
            options.assertCurrent?.((await deps.configStore.getWorkspace(id)) ?? existing);
            const saved = await deps.configStore.saveWorkspace(next, beforeSave);
            followThroughChange.committed = true;
            deps.onChanged?.();
            reportModeChange();
            if (saved.permission !== "none") {
              ensureResumedOnExit();
              await deps.scheduleService.resumeWorkspace(saved.id);
            }
            keepPaused();
            return saved;
          },
        );
      } finally {
        try {
          await followThroughChange.finish?.(followThroughChange.committed);
        } finally {
          finishMutation();
        }
      }
    },

    /**
     * Whether `changeMissingFolder` can apply to this workspace at all: it has
     * a folder of the person's own and that folder is missing. Throws the
     * refusal; the folder picker asks this first, so it never opens for nothing.
     */
    async assertMissingFolderReplaceable(workspaceId: string): Promise<Workspace> {
      const id = nonEmptyString(workspaceId, "id");
      const workspace = await deps.configStore.getWorkspace(id);
      if (!workspace) throw new Error(`Workspace ${id} not found.`);
      if (!workspace.folderPath) throw new Error("This workspace has no folder to change.");
      if (workspace.noWorkspace || workspace.managedWorktree) {
        throw new Error("Aiden manages this folder, so it can't be changed.");
      }
      const missing = deps.folderMissing ?? (async () => false);
      if (!(await missing(workspace))) {
        throw new Error(
          "This workspace's folder is still there. Only a missing folder can be changed.",
        );
      }
      return workspace;
    },

    /**
     * Point a workspace whose folder went missing (moved, renamed, deleted or
     * on a drive that is not connected) at another folder, chosen in main's
     * folder picker. The workspace keeps its id, chats, settings, access,
     * memory and scheduled tasks. Refused while the old folder is still there,
     * for Aiden's own folders (No workspace, managed worktrees), and for a
     * folder another workspace already uses. Every refusal comes before
     * anything of the workspace's is stopped.
     */
    async changeMissingFolder(
      workspaceId: string,
      folderPath: string,
      options: WorkspaceApplicationMutationOptions = {},
    ): Promise<Workspace> {
      const id = nonEmptyString(workspaceId, "id");
      const chosen = nonEmptyString(folderPath, "folderPath");
      const registeredElsewhere = async (canonicalPath: string) =>
        (await deps.configStore.listWorkspaces()).some(
          (workspace) => workspace.id !== id && workspace.folderPath === canonicalPath,
        );
      // Cheap refusals first, before the mutation gate stops anything.
      const before = await service.assertMissingFolderReplaceable(id);
      options.assertCurrent?.(before);
      const previousFolderPath = before.folderPath!;
      const canonicalPath = await deps.realpath(chosen);
      if (!(await deps.stat(canonicalPath)).isDirectory()) {
        throw new Error("Choose a folder for this workspace.");
      }
      if (canonicalPath === previousFolderPath) {
        throw new Error("Choose a different folder: that one is still missing.");
      }
      if (await registeredElsewhere(canonicalPath)) {
        throw new Error("That folder is already registered as an Aiden workspace.");
      }
      const finishMutation = deps.workspaceMutationGate.begin(id);
      try {
        await deps.workspaceOperationRegistry.cancelAndSettle(id);
        const existing = await service.assertMissingFolderReplaceable(id);
        options.assertCurrent?.(existing);
        if (existing.folderPath !== previousFolderPath) {
          throw new Error("This workspace changed while its folder was being replaced. Try again.");
        }
        // Nothing may keep running against the old path: its terminals,
        // browser, replies, background jobs and Git watcher all close.
        deps.terminalService.closeForWorkspace(id);
        deps.browserService?.closeForWorkspace(id);
        deps.gitWatcher?.close(id);
        await deps.llmClient.cancelWorkspaceAndSettle(id);
        const finishFollowThrough = await deps.followThrough?.closeForWorkspace(id);
        let saved: Workspace | undefined;
        let memoryMove: { finish(saved: boolean): Promise<void> } | undefined;
        try {
          // Memory is scoped by folder, so it follows the workspace. The intent
          // is written first, so a failed or interrupted move finishes later.
          memoryMove = await deps.beginFolderMemoryMove?.(id, previousFolderPath, canonicalPath);
          // With folder registration, so two workspaces never claim one folder.
          saved = await serializeFolderCreation(async () => {
            if (await registeredElsewhere(canonicalPath)) {
              throw new Error("That folder is already registered as an Aiden workspace.");
            }
            return deps.configStore.saveWorkspace(
              { ...existing, folderPath: canonicalPath, updatedAt: deps.now() },
              async (current) => {
                if (current?.folderPath !== previousFolderPath) {
                  throw new Error(
                    "This workspace changed while its folder was being replaced. Try again.",
                  );
                }
                await options.beforeSave?.(current);
              },
            );
          });
        } finally {
          await finishFollowThrough?.(saved !== undefined);
          await memoryMove?.finish(saved !== undefined);
        }
        deps.designGrants?.revokeRoot(previousFolderPath);
        await deps.designCanvas
          ?.forgetWorkspaceApps?.(id, previousFolderPath)
          .catch((error: unknown) => {
            deps.logError(
              "design",
              "Could not stop design-mode apps after replacing a missing folder.",
              error,
            );
          });
        await deps.toolApprovalRules?.forgetWorkspace(id).catch((error: unknown) => {
          deps.logError(
            "workspace",
            "Could not clear remembered tool approval rules after changing a workspace folder.",
            error,
          );
        });
        deps.onChanged?.();
        await deps.afterFolderChanged?.(saved, previousFolderPath).catch((error: unknown) => {
          deps.logError(
            "workspace",
            "Could not refresh chats after replacing a missing folder.",
            error,
          );
        });
        return saved;
      } finally {
        finishMutation();
      }
    },

    /**
     * "Allow in this workspace" on a Mac card: adds that grant and nothing else.
     * It neither cancels nor waits for the workspace's chats (the chat that
     * asked is about to run the call), and a save that lands in between is
     * read again rather than overwritten. A workspace that no longer exists
     * gets nothing.
     */
    async grantMac(workspaceId: string, grant: MacGrantClass): Promise<Workspace | undefined> {
      for (let attempt = 0; attempt < 3; attempt += 1) {
        const existing = await deps.configStore.getWorkspace(workspaceId);
        if (!existing) return undefined;
        try {
          const saved = await deps.configStore.saveWorkspace(
            workspaceWithMacGrant(existing, grant),
            (current) => {
              if (!current || current.updatedAt !== existing.updatedAt)
                throw new StaleWorkspaceGrant();
            },
          );
          deps.onChanged?.();
          return saved;
        } catch (error) {
          if (!(error instanceof StaleWorkspaceGrant)) throw error;
        }
      }
      throw new Error("The workspace kept changing; its Mac permission was not saved.");
    },

    async remove(
      workspaceId: string,
      options: WorkspaceApplicationMutationOptions = {},
    ): Promise<void> {
      const track = deps.trackDesignOperation ?? (<T>(work: () => Promise<T>) => work());
      return track(async () => {
        const id = nonEmptyString(workspaceId, "id");
        const finishMutation = deps.workspaceMutationGate.begin(id);
        const followThroughChange: {
          finish?: FinishWorkspaceFollowThrough | void;
          committed: boolean;
        } = { committed: false };
        try {
          await deps.workspaceOperationRegistry.cancelAndSettle(id);
          const existing = await deps.configStore.getWorkspace(id);
          if (existing) options.assertCurrent?.(existing);
          deps.terminalService.closeForWorkspace(id);
          deps.browserService?.closeForWorkspace(id);
          assertWorkspaceRecordRemovalAllowed(existing);
          await withWorkspaceScheduleRestoration(
            {
              restoreOnExit: existing?.permission !== "none",
              resume: () => deps.scheduleService.resumeWorkspace(id),
              onResumeError: (error) => {
                deps.logError(
                  "schedule",
                  "Could not restore scheduled tasks after workspace removal failed.",
                  error,
                );
              },
            },
            async ({ keepPaused }) => {
              await deps.llmClient.cancelWorkspaceAndSettle(id);
              followThroughChange.finish = await deps.followThrough?.closeForWorkspace(id);
              await deps.scheduleService.cancelWorkspace(id);
              await deps.configStore.removeWorkspace(id);
              followThroughChange.committed = true;
              if (existing?.folderPath) deps.designGrants?.revokeRoot(existing.folderPath);
              await deps.designCanvas
                ?.removeWorkspace(id, existing?.folderPath)
                .catch((error: unknown) => {
                  deps.logError(
                    "workspace",
                    "Could not remove the workspace's design canvas.",
                    error,
                  );
                });
              await deps.workspaceArtifacts?.removeWorkspace(id).catch((error: unknown) => {
                deps.logError("workspace", "Could not remove the workspace's artifacts.", error);
              });
              await deps.approvalRules?.forgetWorkspace(id).catch((error: unknown) => {
                deps.logError(
                  "workspace",
                  "Could not remove the workspace's approval rules.",
                  error,
                );
              });
              await deps.toolApprovalRules?.forgetWorkspace(id).catch((error: unknown) => {
                deps.logError(
                  "workspace",
                  "Could not remove the workspace's remembered tool approval rules.",
                  error,
                );
              });
              deps.onChanged?.();
              keepPaused();
            },
          );
        } finally {
          try {
            await followThroughChange.finish?.(followThroughChange.committed);
          } finally {
            finishMutation();
          }
          // Every client's removal (this Mac's IPC, a paired device's Remote
          // request) lands here. Closing after a failed remove is harmless.
          deps.gitWatcher?.close(id);
        }
      });
    },
  };
  return service;
}

export { defaultWorkspaceId };
