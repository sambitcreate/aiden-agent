// IPC handlers for host-owned App Proposal cards (`appProposals:*`).
// Every read/approval/decline verifies the active main window, chat ownership,
// non-Bot chat, matching workspace target, and message reference.

import { ipcMain } from "../platform.js";
import { asString } from "../shared/guards.js";
import { chatStore } from "../services/chat-store.js";
import { appProposalService } from "../services/app-proposals/service-main.js";
import {
  parseAppProposalRefs,
  type AppProposalDecisionInput,
} from "../../renderer/shared/app-proposals.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";

const MAX_SECRET_FIELDS = 16;
const MAX_SECRET_VALUE_LENGTH = 16 * 1024;

function parseDecisionInput(raw: unknown): AppProposalDecisionInput {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("Invalid proposal decision.");
  }
  const obj = raw as Record<string, unknown>;
  const proposalId = asString(obj.proposalId, "proposalId");
  const decision = obj.decision;
  if (decision !== "approve" && decision !== "decline") {
    throw new Error("Decision must be approve or decline.");
  }
  const digest = asString(obj.digest, "digest");
  const scopeId =
    typeof obj.scopeId === "string" && obj.scopeId.trim() ? obj.scopeId.trim() : undefined;
  let secrets: Record<string, string> | undefined;
  if (obj.secrets !== undefined) {
    if (!obj.secrets || typeof obj.secrets !== "object" || Array.isArray(obj.secrets)) {
      throw new Error("Invalid proposal secrets payload.");
    }
    const entries = Object.entries(obj.secrets as Record<string, unknown>);
    if (entries.length > MAX_SECRET_FIELDS) {
      throw new Error("Too many secret fields submitted.");
    }
    secrets = Object.create(null) as Record<string, string>;
    for (const [key, val] of entries) {
      if (typeof val === "string") {
        if (val.length > MAX_SECRET_VALUE_LENGTH) {
          throw new Error(`Secret value for "${key}" is too large.`);
        }
        secrets[key] = val;
      }
    }
  }
  return {
    proposalId,
    decision,
    digest,
    ...(scopeId ? { scopeId } : {}),
    ...(secrets ? { secrets } : {}),
  };
}

export function registerAppProposalHandlers(deps: {
  owner: (event: Electron.IpcMainInvokeEvent) => RendererDocumentOwner;
}): void {
  async function assertOwnedProposal(
    event: Electron.IpcMainInvokeEvent,
    chatIdRaw: unknown,
    proposalId: string,
  ): Promise<{ owner: RendererDocumentOwner; chatId: string; workspaceId?: string }> {
    const owner = deps.owner(event);
    const chatId = asString(chatIdRaw, "chatId");
    if (chatId.length > 128) throw new Error("Invalid chat reference.");
    // Check the cached proposal before reading a transcript from disk.
    const existing = await appProposalService.get(proposalId);
    if (existing && existing.chatId !== chatId) {
      throw new Error("This proposal does not belong to the active chat.");
    }
    const chat = await chatStore.getWithImageReferences(chatId);
    if (!chat || chat.botId || owner.isDestroyed()) {
      throw new Error("This proposal is unavailable.");
    }
    const referenced = chat.messages.some((message) =>
      parseAppProposalRefs(message.appProposals)?.some((ref) => ref.id === proposalId),
    );
    if (!referenced) {
      throw new Error("This proposal does not belong to the active chat.");
    }
    if (
      existing &&
      persistedChatWorkspaceId(existing.workspaceId) !== persistedChatWorkspaceId(chat.workspaceId)
    ) {
      throw new Error("This chat's workspace changed. Ask for a fresh proposal.");
    }
    return { owner, chatId, ...(chat.workspaceId ? { workspaceId: chat.workspaceId } : {}) };
  }

  ipcMain.handle("appProposals:get", async (event, chatId: unknown, proposalIdRaw: unknown) => {
    const proposalId = asString(proposalIdRaw, "proposalId");
    await assertOwnedProposal(event, chatId, proposalId);
    return appProposalService.get(proposalId);
  });

  ipcMain.handle("appProposals:list", async (event, chatIdRaw: unknown) => {
    const owner = deps.owner(event);
    const chatId = asString(chatIdRaw, "chatId");
    if (chatId.length > 128) throw new Error("Invalid chat reference.");
    const chat = await chatStore.getMeta(chatId);
    if (!chat || chat.botId || owner.isDestroyed()) {
      throw new Error("Proposals are unavailable for this chat.");
    }
    return appProposalService.list({ chatId });
  });

  ipcMain.handle("appProposals:respond", async (event, chatId: unknown, rawInput: unknown) => {
    const input = parseDecisionInput(rawInput);
    const {
      owner,
      chatId: ownedChatId,
      workspaceId,
    } = await assertOwnedProposal(event, chatId, input.proposalId);
    return appProposalService.respond(input, {
      isCurrent: () => !owner.isDestroyed(),
      expectedChatId: ownedChatId,
      ...(workspaceId ? { expectedWorkspaceId: workspaceId } : {}),
    });
  });
}
