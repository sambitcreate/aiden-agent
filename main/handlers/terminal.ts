// IPC handlers for the user-operated terminal drawer.

import * as fs from "fs/promises";
import { BrowserWindow, createTrustedIpc } from "../platform.js";
import { singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";
import { TERMINAL_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { configStore } from "../services/config-store.js";
import { terminalService } from "../services/terminal.js";
import {
  commitWithWorkspaceMutationAdmission,
  workspaceMutationGate,
} from "../services/workspace-mutation-gate.js";
import { assertManagedWorktreeAdmission } from "../services/managed-worktree-admission.js";
import { assertWorkspaceFolderPresent } from "../services/workspace-folder-presence.js";
import {
  rendererDocumentOwner,
  type RendererDocumentOwner,
} from "../services/renderer-document-owner.js";

function asSessionId(value: unknown): string {
  if (typeof value !== "string" || value.length === 0)
    throw new Error("Expected a terminal session id.");
  return value;
}

async function workspaceFolder(workspaceId: unknown): Promise<{ id: string; folderPath: string }> {
  if (typeof workspaceId !== "string" || workspaceId.length === 0) {
    throw new Error("Expected a workspace id.");
  }
  const workspace = await configStore.getWorkspace(workspaceId);
  if (!workspace?.folderPath)
    throw new Error("Open a folder workspace before starting a terminal.");
  if (workspace.permission === "none")
    throw new Error("Enable workspace access before starting a terminal.");
  await assertWorkspaceFolderPresent(workspace);
  await assertManagedWorktreeAdmission(workspace);
  const stat = await fs.stat(workspace.folderPath);
  if (!stat.isDirectory()) throw new Error("The workspace folder is no longer available.");
  return { id: workspace.id, folderPath: workspace.folderPath };
}

function isWindowActive(window: Electron.BrowserWindow): boolean {
  return !window.isDestroyed() && window.isVisible() && !window.isMinimized() && window.isFocused();
}

function terminalOwner(event: Electron.IpcMainInvokeEvent): RendererDocumentOwner {
  const owner = rendererDocumentOwner(
    event,
    () => new Error("Terminal access requires the active application document."),
  );
  const window = BrowserWindow?.fromWebContents?.(event.sender);
  if (!window || window.isDestroyed()) return owner;
  return {
    ...owner,
    isActive: () => isWindowActive(window),
    onActivityChanged: (listener) => {
      const handle = () => listener();
      window.on("focus", handle);
      window.on("blur", handle);
      window.on("show", handle);
      window.on("hide", handle);
      window.on("minimize", handle);
      window.on("restore", handle);
      return () => {
        if (window.isDestroyed()) return;
        window.removeListener("focus", handle);
        window.removeListener("blur", handle);
        window.removeListener("show", handle);
        window.removeListener("hide", handle);
        window.removeListener("minimize", handle);
        window.removeListener("restore", handle);
      };
    },
  };
}

async function ensureSessionAccess(
  owner: RendererDocumentOwner,
  sessionId: string,
  workspaceId: string,
  mutationSignal: AbortSignal,
): Promise<void> {
  const workspace = await configStore.getWorkspace(workspaceId);
  if (mutationSignal.aborted) {
    throw new Error("The workspace is changing; terminal input is paused.");
  }
  try {
    if (workspace && workspace.permission !== "none") {
      await assertManagedWorktreeAdmission(workspace);
      if (mutationSignal.aborted) {
        throw new Error("The workspace is changing; terminal input is paused.");
      }
      return;
    }
  } catch {
    if (mutationSignal.aborted) {
      throw new Error("The workspace is changing; terminal input is paused.");
    }
    terminalService.close(sessionId, owner);
    throw new Error("The managed worktree changed; the terminal was closed.");
  }
  terminalService.close(sessionId, owner);
  throw new Error("Workspace access is disabled; the terminal was closed.");
}

function withSessionAccess<T>(
  owner: RendererDocumentOwner,
  sessionId: string,
  operation: () => T,
  /** Settles when the operation may run, after its access check. */
  turn: Promise<void> = Promise.resolve(),
): Promise<T> {
  const workspaceId = terminalService.workspaceId(sessionId, owner);
  return commitWithWorkspaceMutationAdmission(
    workspaceMutationGate,
    workspaceId,
    async (mutationSignal) => {
      await ensureSessionAccess(owner, sessionId, workspaceId, mutationSignal);
      await turn;
      return operation;
    },
  );
}

function asWorkspaceId(value: unknown): string {
  if (typeof value !== "string" || value.length === 0) {
    throw new Error("Expected a workspace id.");
  }
  return value;
}

export function registerTerminalHandlers(): void {
  bindTrustedIpcGroup(TERMINAL_IPC_GROUP, createTrustedIpc(), {
    "terminal:create": {
      decode: singleArg(asWorkspaceId),
      handle: async (event, workspaceId) => {
        const owner = terminalOwner(event);
        const admission = workspaceMutationGate.admit(workspaceId);
        const lifecycle = new AbortController();
        const onWorkspaceMutation = () =>
          lifecycle.abort(
            admission.signal.reason instanceof Error
              ? admission.signal.reason
              : new Error("The workspace changed."),
          );
        const onDestroyed = () =>
          lifecycle.abort(new Error("The renderer document is no longer active."));
        if (admission.signal.aborted) onWorkspaceMutation();
        else
          admission.signal.addEventListener("abort", onWorkspaceMutation, {
            once: true,
          });
        const removeOwnerInvalidation = owner.onInvalidated(onDestroyed);
        try {
          const workspace = await workspaceFolder(workspaceId);
          return await terminalService.create(
            workspace.id,
            workspace.folderPath,
            owner,
            lifecycle.signal,
            async () => {
              if (owner.isDestroyed()) {
                throw new Error("The renderer document is no longer active.");
              }
              const latest = await workspaceFolder(workspace.id);
              if (latest.folderPath !== workspace.folderPath) {
                throw new Error("The workspace changed before the terminal could start.");
              }
            },
          );
        } finally {
          admission.signal.removeEventListener("abort", onWorkspaceMutation);
          removeOwnerInvalidation();
          admission.release();
        }
      },
    },
    "terminal:list": {
      decode: singleArg((workspaceId) => workspaceId),
      handle: async (_event, workspaceId) => {
        const workspace = await workspaceFolder(workspaceId);
        return terminalService.listForWorkspace(workspace.id);
      },
    },
    "terminal:attach": {
      decode: tupleArgs(asWorkspaceId, asSessionId),
      handle: async (event, workspaceId, id) => {
        const owner = terminalOwner(event);
        const admission = workspaceMutationGate.admit(workspaceId);
        try {
          const workspace = await workspaceFolder(workspaceId);
          if (admission.signal.aborted) {
            throw new Error("The workspace is changing; terminal attach is paused.");
          }
          return await terminalService.attach(id, workspace.id, owner);
        } finally {
          admission.release();
        }
      },
    },
    "terminal:snapshot": {
      decode: singleArg(asSessionId),
      handle: async (event, id) => {
        const owner = terminalOwner(event);
        return withSessionAccess(owner, id, () => terminalService.snapshot(id, owner));
      },
    },
    "terminal:write": {
      decode: tupleArgs(asSessionId, (data) => data),
      handle: async (event, id, data) => {
        const owner = terminalOwner(event);
        // Each keystroke is its own write; their checks run side by side, but they
        // reach the shell in the order they were typed.
        const place = terminalService.input.enter(id);
        try {
          await withSessionAccess(
            owner,
            id,
            () => terminalService.write(id, data, owner),
            place.previous,
          );
        } finally {
          place.done();
        }
      },
    },
    "terminal:resize": {
      decode: tripleArgs(
        asSessionId,
        (cols) => cols,
        (rows) => rows,
      ),
      handle: async (event, id, cols, rows) => {
        const owner = terminalOwner(event);
        return withSessionAccess(owner, id, () => terminalService.resize(id, cols, rows, owner));
      },
    },
    "terminal:detach": {
      decode: singleArg(asSessionId),
      handle: (event, id) => terminalService.detach(id, terminalOwner(event)),
    },
    "terminal:close": {
      decode: singleArg(asSessionId),
      handle: (event, id) => terminalService.close(id, terminalOwner(event)),
    },
    "terminal:foregroundCommand": {
      decode: singleArg(asSessionId),
      handle: (event, id) => terminalService.foregroundCommand(id, terminalOwner(event)),
    },
  });
}
