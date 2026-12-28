import { app, shell } from "electron";
import { createTrustedIpc } from "../platform.js";
import { noArgs, singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { BROWSER_IPC_GROUP } from "./feature-lazy-groups.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { browserService } from "../services/browser/service.js";
import { botIdForBrowserWorkspace } from "../services/browser/bot-workspaces.js";
import { configStore } from "../services/config-store.js";
import { externalUrl } from "../services/browser/core.js";
import { resolveExternalWorkspaceDocument } from "../services/browser/external-document.js";
import { dismissBrowserMenu, popupBrowserMenu } from "../services/browser/popup-menu.js";
import type { BrowserCommand, BrowserMenuItem } from "../../renderer/shared/browser.js";
import { findBrowserRecording, readBrowserRecording } from "../services/browser/recordings.js";
import { showItemInFolderWithFallback } from "../services/reveal-in-folder.js";

export function registerBrowserHandlers(): void {
  bindTrustedIpcGroup(BROWSER_IPC_GROUP, createTrustedIpc(), {
    "browser:popup-menu": {
      decode: tripleArgs(
        (id) => id as string,
        (point) => point as { x: number; y: number },
        (items) => items as BrowserMenuItem[],
      ),
      handle: (event, id, point, items) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Browser menus require the active application document."),
        );
        return popupBrowserMenu(event.sender, owner, id, point, items);
      },
    },
    "browser:dismiss-menu": {
      decode: singleArg((id) => id as string),
      handle: (event, id) => {
        rendererDocumentOwner(
          event,
          () => new Error("Browser menus require the active application document."),
        );
        dismissBrowserMenu(event.sender, id);
      },
    },
    "browser:get-state": {
      decode: singleArg((workspaceId) => workspaceId),
      handle: async (event, workspaceId) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Browser access requires the active application document."),
        );
        if (typeof workspaceId !== "string" || !workspaceId)
          throw new Error("A valid workspace is required for the browser.");
        // A Bot's managed workspace is admitted once main registered it, and its
        // browser moves to whichever window now shows that Bot.
        if (botIdForBrowserWorkspace(workspaceId) !== undefined) {
          browserService.transferOwner(workspaceId, owner);
          return browserService.getState(workspaceId);
        }
        if (!(await configStore.getWorkspace(workspaceId)))
          throw new Error("A valid workspace is required for the browser.");
        browserService.attachOwner(workspaceId, owner);
        return browserService.getState(workspaceId);
      },
    },
    "browser:command": {
      decode: tripleArgs(
        (workspaceId) => workspaceId,
        (command) => command,
        (presentationChatId) => presentationChatId,
      ),
      handle: async (event, workspaceId, command, presentationChatId) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Browser access requires the active application document."),
        );
        if (typeof workspaceId !== "string" || !workspaceId)
          throw new Error("A valid workspace is required for the browser.");
        const lifecycle = new AbortController();
        const cleanup = owner.onInvalidated(() =>
          lifecycle.abort(new Error("The browser's application document changed.")),
        );
        try {
          return await browserService.command(workspaceId, command as BrowserCommand, {
            owner,
            signal: lifecycle.signal,
            source: "user",
            ...(typeof presentationChatId === "string" && presentationChatId.length <= 256
              ? { presentationChatId }
              : {}),
          });
        } finally {
          cleanup();
        }
      },
    },
    // A recording the agent made, played in its chat. Only the recorder's own
    // ids are opened, from Aiden's own folder; a chat names them in its timeline.
    "browser:recording": {
      decode: singleArg((recordingId) => recordingId),
      handle: async (event, recordingId) => {
        rendererDocumentOwner(
          event,
          () => new Error("Recordings require the active application document."),
        );
        if (typeof recordingId !== "string") throw new Error("A recording id is required.");
        const recording = await readBrowserRecording(app.getPath("userData"), recordingId);
        return recording
          ? { mimeType: recording.mimeType, data: new Uint8Array(recording.data) }
          : null;
      },
    },
    "browser:reveal-recording": {
      decode: singleArg((recordingId) => recordingId),
      handle: async (event, recordingId) => {
        rendererDocumentOwner(
          event,
          () => new Error("Recordings require the active application document."),
        );
        if (typeof recordingId !== "string") throw new Error("A recording id is required.");
        const recording = await findBrowserRecording(app.getPath("userData"), recordingId);
        if (!recording) throw new Error("This recording is no longer on this computer.");
        await showItemInFolderWithFallback(recording.path);
      },
    },
    "browser:link-preference": {
      decode: noArgs,
      handle: (event) => {
        rendererDocumentOwner(
          event,
          () => new Error("Link settings require the active application document."),
        );
        return browserService.linkOpening();
      },
    },
    "browser:set-link-preference": {
      decode: singleArg((value) => value),
      handle: (event, value) => {
        rendererDocumentOwner(
          event,
          () => new Error("Link settings require the active application document."),
        );
        return browserService.setLinkOpening(value);
      },
    },
    "browser:open-external": {
      decode: singleArg((value) => value),
      handle: async (event, value) => {
        rendererDocumentOwner(
          event,
          () => new Error("Opening links requires the active application document."),
        );
        await shell.openExternal(externalUrl(value));
      },
    },
    // A chat file link's "Open in system browser": a workspace HTML or PDF file
    // handed to the default app for its type.
    "browser:open-file-external": {
      decode: tupleArgs(
        (workspaceId) => workspaceId,
        (filePath) => filePath,
      ),
      handle: async (event, workspaceId, filePath) => {
        rendererDocumentOwner(
          event,
          () => new Error("Opening files requires the active application document."),
        );
        const workspace =
          typeof workspaceId === "string" ? await configStore.getWorkspace(workspaceId) : undefined;
        if (!workspace?.folderPath || workspace.permission === "none")
          throw new Error("Workspace file access is not available.");
        if (typeof filePath !== "string") throw new Error("A document path is required.");
        const failure = await shell.openPath(
          await resolveExternalWorkspaceDocument(workspace.folderPath, filePath),
        );
        if (failure) throw new Error(failure);
      },
    },
  });
}
