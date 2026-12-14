// Wave 3.1: On-demand Chat management tool (`aiden_manage_chats`).
//
// Lets Aiden list, search (2-permit AbortSignal-aware semaphore per T3 `readsHistory`),
// read (bounded with aggregate char budget), rename, pin/done (triage), fork (idle chats),
// create, switch, and configure (model/thinking only) regular non-Bot chats while enforcing
// a workspace privilege ceiling (`none <= ask <= full`) and RunTaint propagation.

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import type { GenerationThinkingLevel } from "../../renderer/shared/generation-thinking.js";

export const AIDEN_MANAGE_CHATS_TOOL_NAME = "aiden_manage_chats";

export type ChatWorkspacePrivilege = "none" | "ask" | "full";

const PRIVILEGE_RANK: Record<ChatWorkspacePrivilege, number> = {
  none: 0,
  ask: 1,
  full: 2,
};

export type ChatManageApprovalClass = false | "mutate" | "explicit";

export function chatManageRequiresApproval(
  toolName: string,
  args: unknown,
): ChatManageApprovalClass {
  if (toolName !== AIDEN_MANAGE_CHATS_TOOL_NAME) return false;
  if (!args || typeof args !== "object" || Array.isArray(args)) return false;
  const a = args as { action?: unknown; providerId?: unknown; model?: unknown };
  if (a.action === "configure" && (a.providerId !== undefined || a.model !== undefined)) {
    return "explicit";
  }
  if (
    a.action === "rename" ||
    a.action === "pin" ||
    a.action === "done" ||
    a.action === "fork" ||
    a.action === "create" ||
    a.action === "configure"
  ) {
    return "mutate";
  }
  return false;
}

export function isTargetPrivilegeAllowed(
  caller: ChatWorkspacePrivilege,
  target: ChatWorkspacePrivilege,
): boolean {
  return PRIVILEGE_RANK[target] <= PRIVILEGE_RANK[caller];
}

// 2-permit AbortSignal-aware concurrency semaphore (T3 `readsHistory` pattern).
const MAX_CONCURRENT_SEARCHES = 2;
let activeSearches = 0;
interface SearchWaiter {
  grant: () => void;
  cancel: () => void;
}
const searchWaiters: SearchWaiter[] = [];

async function withSearchSemaphore<T>(
  signal: AbortSignal | undefined,
  work: () => Promise<T>,
): Promise<T> {
  if (signal?.aborted) throw new Error("Chat search was cancelled.");
  if (activeSearches >= MAX_CONCURRENT_SEARCHES) {
    await new Promise<void>((resolve, reject) => {
      const waiter: SearchWaiter = {
        grant: () => {
          signal?.removeEventListener("abort", onAbort);
          resolve();
        },
        cancel: () => {
          const idx = searchWaiters.indexOf(waiter);
          if (idx !== -1) searchWaiters.splice(idx, 1);
          reject(new Error("Chat search was cancelled."));
        },
      };
      const onAbort = () => waiter.cancel();
      signal?.addEventListener("abort", onAbort, { once: true });
      searchWaiters.push(waiter);
    });
  } else {
    activeSearches += 1;
  }
  try {
    return await work();
  } finally {
    // Hand the permit straight to the next waiter, so a new search cannot take it first.
    const next = searchWaiters.shift();
    if (next) next.grant();
    else activeSearches -= 1;
  }
}

export interface ManagedChatSummary {
  id: string;
  title: string;
  workspaceId: string;
  workspacePrivilege: ChatWorkspacePrivilege;
  updatedAt: number;
  messageCount?: number;
  pinned?: boolean;
  done?: boolean;
  providerId?: string;
  model?: string;
}

export interface ManagedChatMessageExcerpt {
  id: string;
  role: "user" | "assistant";
  content: string;
  createdAt: number;
}

export interface ChatManagePort {
  listChats(workspaceId?: string): Promise<ManagedChatSummary[]>;
  getChatMeta(chatId: string): Promise<ManagedChatSummary | undefined>;
  readChatMessages(
    chatId: string,
    limit: number,
    maxCharsPerMessage: number,
    maxTotalChars: number,
  ): Promise<ManagedChatMessageExcerpt[]>;
  searchChats(
    query: string,
    options: {
      workspaceId?: string;
      callerPrivilege: ChatWorkspacePrivilege;
      limit: number;
      signal?: AbortSignal;
    },
  ): Promise<Array<{ chatId: string; title: string; snippet: string; updatedAt: number }>>;
  renameChat(chatId: string, title: string): Promise<{ id: string; title: string }>;
  setChatTriage(
    chatId: string,
    patch: { pinned?: boolean; done?: boolean },
  ): Promise<{ pinned: boolean; done: boolean }>;
  forkChat(chatId: string): Promise<{ id: string; title: string; workspaceId: string }>;
  createChat(options: {
    workspaceId: string;
    title?: string;
  }): Promise<{ id: string; title: string; workspaceId: string }>;
  switchChat(chatId: string): Promise<{ status: "opened" | "blocked" | "unavailable" }>;
  configureCurrentChat(patch: {
    chatId?: string;
    providerId?: string;
    model?: string;
    thinkingLevel?: GenerationThinkingLevel;
  }): Promise<{ providerId?: string; model?: string; thinkingLevel?: GenerationThinkingLevel }>;
}

const MAX_LIST_LIMIT = 50;
const MAX_READ_MESSAGES = 30;
const MAX_READ_CHARS = 3_000;
const MAX_READ_TOTAL_CHARS = 24_000;

const MANAGE_CHATS_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("list"),
      Type.Literal("search"),
      Type.Literal("read"),
      Type.Literal("rename"),
      Type.Literal("pin"),
      Type.Literal("done"),
      Type.Literal("fork"),
      Type.Literal("switch"),
      Type.Literal("create"),
      Type.Literal("configure"),
    ]),
    chatId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
    workspaceId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
    query: Type.Optional(Type.String({ minLength: 1, maxLength: 200 })),
    title: Type.Optional(Type.String({ minLength: 1, maxLength: 200 })),
    value: Type.Optional(Type.Boolean()),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: MAX_LIST_LIMIT })),
    providerId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
    model: Type.Optional(Type.String({ minLength: 1, maxLength: 200 })),
    thinkingLevel: Type.Optional(
      Type.Union([
        Type.Literal("off"),
        Type.Literal("minimal"),
        Type.Literal("low"),
        Type.Literal("medium"),
        Type.Literal("high"),
        Type.Literal("xhigh"),
      ]),
    ),
  },
  { additionalProperties: false },
);

function jsonResult(value: unknown, outside = false) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: outside ? ({ outside: true } as const) : null,
  };
}

export function createAidenManageChatsTool(options: {
  currentChatId: string;
  currentWorkspaceId: string;
  callerPrivilege: ChatWorkspacePrivilege;
  port: ChatManagePort;
}): AgentTool {
  async function requireAllowedChat(chatId: string): Promise<ManagedChatSummary> {
    const meta = await options.port.getChatMeta(chatId);
    if (!meta) throw new Error(`Chat "${chatId}" was not found.`);
    if (!isTargetPrivilegeAllowed(options.callerPrivilege, meta.workspacePrivilege)) {
      throw new Error(
        `Chat "${chatId}" belongs to a higher-privilege workspace and cannot be accessed from this chat.`,
      );
    }
    if (meta.workspaceId !== options.currentWorkspaceId) {
      throw new Error(
        `Chat "${chatId}" belongs to a different workspace and cannot be accessed from this chat.`,
      );
    }
    return meta;
  }

  const tool: AgentTool = {
    name: AIDEN_MANAGE_CHATS_TOOL_NAME,
    label: "Manage chats",
    description:
      "List, search, read, rename, pin, mark done, fork (idle chats), switch to, create, or configure (model/thinking level for subsequent turns) regular non-Bot chats within your workspace privilege ceiling. Never changes workspace permissions.",
    parameters: MANAGE_CHATS_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Chat management request was cancelled.");
      const args = rawArgs as {
        action: string;
        chatId?: string;
        workspaceId?: string;
        query?: string;
        title?: string;
        value?: boolean;
        limit?: number;
        providerId?: string;
        model?: string;
        thinkingLevel?: GenerationThinkingLevel;
      };

      switch (args.action) {
        case "list": {
          if (args.workspaceId && args.workspaceId !== options.currentWorkspaceId) {
            throw new Error(
              "Cross-workspace chat listing is not permitted. Only chats in the current workspace can be listed.",
            );
          }
          const limit = Math.min(args.limit ?? 20, MAX_LIST_LIMIT);
          const all = await options.port.listChats(options.currentWorkspaceId);
          const filtered = all
            .filter(
              (c) =>
                c.workspaceId === options.currentWorkspaceId &&
                isTargetPrivilegeAllowed(options.callerPrivilege, c.workspacePrivilege),
            )
            .slice(0, limit);
          return jsonResult({ chats: filtered });
        }
        case "search": {
          if (args.workspaceId && args.workspaceId !== options.currentWorkspaceId) {
            throw new Error(
              "Cross-workspace chat search is not permitted. Only chats in the current workspace can be searched.",
            );
          }
          const query = args.query?.trim();
          if (!query) throw new Error("Provide a non-empty search query.");
          const limit = Math.min(args.limit ?? 15, MAX_LIST_LIMIT);
          return withSearchSemaphore(signal, async () => {
            if (signal?.aborted) throw new Error("Chat search was cancelled.");
            const matches = await options.port.searchChats(query, {
              workspaceId: options.currentWorkspaceId,
              callerPrivilege: options.callerPrivilege,
              limit,
              signal,
            });
            // Mark cross-chat search results as outside content so RunTaint propagates across chats.
            return jsonResult({ query, matches }, true);
          });
        }
        case "read": {
          const targetId = args.chatId ?? options.currentChatId;
          const meta = await requireAllowedChat(targetId);
          const limit = Math.min(args.limit ?? 15, MAX_READ_MESSAGES);
          const messages = await options.port.readChatMessages(
            targetId,
            limit,
            MAX_READ_CHARS,
            MAX_READ_TOTAL_CHARS,
          );
          const isOtherChat = targetId !== options.currentChatId;
          return jsonResult(
            {
              chat: { id: meta.id, title: meta.title, workspaceId: meta.workspaceId },
              messages,
            },
            isOtherChat,
          );
        }
        case "rename": {
          const targetId = args.chatId ?? options.currentChatId;
          const title = args.title?.trim();
          if (!title) throw new Error("Provide a non-empty title.");
          await requireAllowedChat(targetId);
          return jsonResult(await options.port.renameChat(targetId, title));
        }
        case "pin": {
          const targetId = args.chatId ?? options.currentChatId;
          await requireAllowedChat(targetId);
          const pinned = args.value ?? true;
          return jsonResult({
            chatId: targetId,
            ...(await options.port.setChatTriage(targetId, { pinned })),
          });
        }
        case "done": {
          const targetId = args.chatId ?? options.currentChatId;
          await requireAllowedChat(targetId);
          const done = args.value ?? true;
          return jsonResult({
            chatId: targetId,
            ...(await options.port.setChatTriage(targetId, { done })),
          });
        }
        case "fork": {
          if (!args.chatId || args.chatId === options.currentChatId) {
            throw new Error(
              "Provide an idle chatId to fork; the currently generating chat cannot be forked mid-response.",
            );
          }
          await requireAllowedChat(args.chatId);
          return jsonResult(await options.port.forkChat(args.chatId));
        }
        case "switch": {
          if (!args.chatId) throw new Error("Provide chatId to switch to.");
          await requireAllowedChat(args.chatId);
          return jsonResult({
            chatId: args.chatId,
            ...(await options.port.switchChat(args.chatId)),
          });
        }
        case "create": {
          const created = await options.port.createChat({
            workspaceId: options.currentWorkspaceId,
            ...(args.title?.trim() ? { title: args.title.trim() } : {}),
          });
          return jsonResult(created);
        }
        case "configure": {
          if (
            args.providerId === undefined &&
            args.model === undefined &&
            args.thinkingLevel === undefined
          ) {
            throw new Error("Provide providerId, model, or thinkingLevel to configure this chat.");
          }
          if ((args.providerId && !args.model) || (!args.providerId && args.model)) {
            throw new Error("Provide both providerId and model together when switching models.");
          }
          const targetId = args.chatId ?? options.currentChatId;
          if (targetId !== options.currentChatId) {
            await requireAllowedChat(targetId);
          }
          const updated = await options.port.configureCurrentChat({
            chatId: targetId,
            ...(args.providerId ? { providerId: args.providerId } : {}),
            ...(args.model ? { model: args.model } : {}),
            ...(args.thinkingLevel ? { thinkingLevel: args.thinkingLevel } : {}),
          });
          return jsonResult({ chatId: targetId, ...updated });
        }
        default:
          throw new Error("Unsupported aiden_manage_chats action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "List, search, read, rename, pin, mark done, fork, switch, create, or configure chats.",
  );
}
