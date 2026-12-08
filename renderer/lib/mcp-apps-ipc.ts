import { invoke, onNotification } from "./ipc-bridge";
import type { McpAppIndexEntryV1, McpAppViewV1 } from "../shared/mcp-apps";

export interface McpAppToolApproval {
  approvalId: string;
  serverName: string;
  tool: { name: string; title?: string; description?: string };
  arguments: string;
}

export type McpAppToolCallOutcome =
  | { status: "result"; result: Record<string, unknown> }
  | { status: "approval"; approval: McpAppToolApproval }
  /** Aiden's rules refused it: `notice` is for Aiden's UI; the app gets `MCP_APP_REFUSED_TEXT`. */
  | { status: "refused"; notice: string };

export const mcpAppsApi = {
  list: (chatId: string) => invoke<McpAppIndexEntryV1[]>("mcp:apps:list", { chatId }),
  open: (chatId: string, appId: string) =>
    invoke<{ src: string; view: McpAppViewV1 }>("mcp:apps:open", { chatId, appId }),
  callTool: (chatId: string, appId: string, name: string, args: Record<string, unknown>) =>
    invoke<McpAppToolCallOutcome>("mcp:apps:callTool", { chatId, appId, name, arguments: args }),
  confirmTool: (chatId: string, appId: string, approvalId: string) =>
    invoke<McpAppToolCallOutcome>("mcp:apps:confirmTool", { chatId, appId, approvalId }),
  dismissTool: (chatId: string, appId: string, approvalId: string) =>
    invoke<void>("mcp:apps:dismissTool", { chatId, appId, approvalId }),
  readResource: (chatId: string, appId: string, uri: string) =>
    invoke<unknown>("mcp:apps:readResource", { chatId, appId, uri }),
  updateModelContext: (chatId: string, appId: string, params: Record<string, unknown>) =>
    invoke<void>("mcp:apps:updateModelContext", { chatId, appId, params }),
  download: (chatId: string, appId: string, params: Record<string, unknown>) =>
    invoke<{ saved: number }>("mcp:apps:download", { chatId, appId, params }),
  onChanged: (listener: (event: { chatId: string }) => void) =>
    onNotification<{ chatId: string }>("mcp:apps:changed", listener),
};
