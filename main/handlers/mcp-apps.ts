// IPC for MCP Apps. Only the active main document may call these; the app's
// frame never reaches them directly. Its messages arrive through the
// renderer's host bridge, which has already checked their source and shape,
// and every input is checked again here.
import { writeFile } from "node:fs/promises";
import { BrowserWindow, dialog, type IpcMainInvokeEvent } from "electron";
import { createTrustedIpc } from "../platform.js";
import { singleArg } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { MCP_APP_IPC_GROUP } from "./feature-lazy-groups.js";
import { isRecord } from "../shared/guards.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { McpAppStoreUnavailableError } from "../services/mcp-apps-store.js";
import { mcpAppRequests, mcpAppStore } from "../services/mcp-apps-main.js";
import { quarantineDownloadedFile } from "../services/download-quarantine.js";
import {
  parseMcpAppDownload,
  parseMcpAppResourceRead,
  parseMcpAppToolCall,
} from "../../renderer/shared/mcp-apps.js";

function input(value: unknown): Record<string, unknown> {
  if (!isRecord(value) || Array.isArray(value)) throw new Error("Invalid MCP app request.");
  return value;
}

function chatId(value: Record<string, unknown>): string {
  const id = value.chatId;
  if (typeof id !== "string" || id.length === 0 || id.length > 512)
    throw new Error("Invalid chat id.");
  return id;
}

function appId(value: Record<string, unknown>): string {
  const id = value.appId;
  if (typeof id !== "string" || !/^[0-9a-f]{32}$/u.test(id)) throw new Error("Invalid app id.");
  return id;
}

function approvalId(value: Record<string, unknown>): string {
  const id = value.approvalId;
  if (typeof id !== "string" || !/^[0-9a-f]{32}$/u.test(id))
    throw new Error("Invalid approval id.");
  return id;
}

function owner(event: IpcMainInvokeEvent) {
  return rendererDocumentOwner(
    event,
    () => new Error("MCP apps require the active application document."),
  );
}

/** Abort the request when the document that asked goes away. */
async function whileOwned<T>(
  event: IpcMainInvokeEvent,
  run: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const current = owner(event);
  const controller = new AbortController();
  const stop = current.onInvalidated(() => controller.abort());
  try {
    return await run(controller.signal);
  } finally {
    stop();
  }
}

export function registerMcpAppHandlers(): void {
  bindTrustedIpcGroup(MCP_APP_IPC_GROUP, createTrustedIpc(), {
    "mcp:apps:list": {
      decode: singleArg((raw) => raw),
      handle: async (event, raw) => {
        owner(event);
        try {
          return await mcpAppStore().list(chatId(input(raw)));
        } catch (error) {
          if (error instanceof McpAppStoreUnavailableError) return [];
          throw error;
        }
      },
    },

    "mcp:apps:open": {
      decode: singleArg((raw) => raw),
      handle: (event, raw) =>
        whileOwned(event, (signal) => {
          const request = input(raw);
          return mcpAppRequests().open(chatId(request), appId(request), signal);
        }),
    },

    "mcp:apps:callTool": {
      decode: singleArg((raw) => raw),
      handle: (event, raw) =>
        whileOwned(event, (signal) => {
          const request = input(raw);
          const call = parseMcpAppToolCall(request);
          if (!call) throw new Error("tools/call needs a tool name and object arguments.");
          return mcpAppRequests().callTool(chatId(request), appId(request), call, signal);
        }),
    },

    /** Run on Aiden's approval card: only the call that card showed, by its id. */
    "mcp:apps:confirmTool": {
      decode: singleArg((raw) => raw),
      handle: (event, raw) =>
        whileOwned(event, (signal) => {
          const request = input(raw);
          return mcpAppRequests().confirmTool(
            chatId(request),
            appId(request),
            approvalId(request),
            signal,
          );
        }),
    },

    "mcp:apps:dismissTool": {
      decode: singleArg((raw) => raw),
      handle: (event, raw) => {
        owner(event);
        const request = input(raw);
        mcpAppRequests().dismissTool(chatId(request), appId(request), approvalId(request));
      },
    },

    "mcp:apps:readResource": {
      decode: singleArg((raw) => raw),
      handle: (event, raw) =>
        whileOwned(event, (signal) => {
          const request = input(raw);
          const uri = parseMcpAppResourceRead(request);
          if (!uri) throw new Error("resources/read needs a uri.");
          return mcpAppRequests().readResource(chatId(request), appId(request), uri, signal);
        }),
    },

    "mcp:apps:updateModelContext": {
      decode: singleArg((raw) => raw),
      handle: async (event, raw) => {
        owner(event);
        const request = input(raw);
        const params = request.params;
        if (!isRecord(params) || Array.isArray(params)) throw new Error("Invalid model context.");
        await mcpAppRequests().updateModelContext(chatId(request), appId(request), params);
      },
    },

    /** Files the person chose to save from an app: each through the system save panel. */
    "mcp:apps:download": {
      decode: singleArg((raw) => raw),
      handle: async (event, raw) => {
        const current = owner(event);
        const request = input(raw);
        // The app must still exist in this chat.
        await mcpAppStore().get(chatId(request), appId(request));
        const files = parseMcpAppDownload(isRecord(request.params) ? request.params : {});
        if (!files) throw new Error("The app's download is not an embedded file within the limit.");
        const parent = BrowserWindow.fromWebContents(event.sender);
        if (!parent || parent.isDestroyed()) throw new Error("The window is unavailable.");
        let saved = 0;
        for (const file of files) {
          if (current.isDestroyed()) break;
          const result = await dialog.showSaveDialog(parent, {
            title: "Save file from app",
            defaultPath: file.name,
            properties: ["createDirectory", "showOverwriteConfirmation"],
          });
          if (result.canceled || !result.filePath) continue;
          await writeFile(result.filePath, Buffer.from(file.base64, "base64"));
          // Gatekeeper checks it before it opens, as for a browser download.
          await quarantineDownloadedFile(result.filePath);
          saved += 1;
        }
        return { saved };
      },
    },
  });
}
