// Electron-free core for host-owned App Proposal IPC handlers (`appProposals:*`).
// Every read/approval/decline verifies the active main window, chat ownership,
// non-Bot chat, matching workspace target, and message reference.

import { asString } from "../shared/guards.js";
import {
  APP_PROPOSAL_WIRE_BOUNDS,
  PROBLEM_REPORT_PROPOSAL_KIND,
  isWireSafeProposalSecretKey,
  parseAppProposalRefs,
  type AppProposalDecisionInput,
  type AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";

export function parseAppProposalDecisionInput(raw: unknown): AppProposalDecisionInput {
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
    if (entries.length > APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields) {
      throw new Error("Too many secret fields submitted.");
    }
    let totalChars = 0;
    secrets = Object.create(null) as Record<string, string>;
    for (const [key, val] of entries) {
      if (!isWireSafeProposalSecretKey(key)) {
        throw new Error(`Invalid secret field key "${key}".`);
      }
      if (typeof val !== "string") {
        throw new Error(`Invalid secret field value for "${key}".`);
      }
      if (val.length > APP_PROPOSAL_WIRE_BOUNDS.maxSecretValueChars) {
        throw new Error(`Secret value for "${key}" is too large.`);
      }
      totalChars += val.length;
      if (totalChars > APP_PROPOSAL_WIRE_BOUNDS.maxTotalSecretChars) {
        throw new Error("Submitted secret payload is too large.");
      }
      secrets[key] = val;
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

export interface AppProposalHandlerIpc {
  handle(
    channel: string,
    listener: (
      event: Electron.IpcMainInvokeEvent,
      ...args: unknown[]
    ) => Promise<unknown> | unknown,
  ): void;
}

export interface AppProposalHandlerChats {
  getWithImageReferences(chatId: string): Promise<{
    botId?: string;
    workspaceId?: string;
    messages: Array<{ appProposals?: unknown }>;
  } | null>;
}

export interface AppProposalHandlerService {
  get(proposalId: string): Promise<AppProposalView | null>;
  respond(
    input: AppProposalDecisionInput,
    options?: {
      isCurrent?: () => boolean;
      expectedChatId?: string;
      expectedWorkspaceId?: string;
    },
  ): Promise<AppProposalView>;
}

export function registerAppProposalHandlersWithDeps(deps: {
  owner: (event: Electron.IpcMainInvokeEvent) => RendererDocumentOwner;
  ipc: AppProposalHandlerIpc;
  chats: AppProposalHandlerChats;
  proposals: AppProposalHandlerService;
  /** Verifies that a durable Bot session explicitly emitted `proposalId` for `expectedChatId`. */
  hasBotProposalRef?: (
    botId: string,
    proposalId: string,
    expectedChatId?: string,
  ) => Promise<boolean>;
}): void {
  const { ipc, chats, proposals, hasBotProposalRef } = deps;

  async function assertOwnedProposal(
    event: Electron.IpcMainInvokeEvent,
    chatIdRaw: unknown,
    proposalId: string,
  ): Promise<{ owner: RendererDocumentOwner; chatId: string; workspaceId?: string }> {
    const owner = deps.owner(event);
    const chatId = asString(chatIdRaw, "chatId");
    if (chatId.length > 128) throw new Error("Invalid chat reference.");
    // Check the cached proposal before reading a transcript from disk.
    const existing = await proposals.get(proposalId);
    if (existing && existing.chatId !== chatId) {
      throw new Error("This proposal does not belong to the active chat.");
    }
    const chat = await chats.getWithImageReferences(chatId);
    if (!chat || owner.isDestroyed()) {
      throw new Error("This proposal is unavailable.");
    }
    if (chat.botId) {
      // Fail-closed Bot boundary: ONLY `system.report_problem` proposals backed by a
      // verified durable Bot session entry are permitted on Bot chats. Every other
      // proposal kind (and missing/evicted proposals) stays strictly rejected.
      if (!existing || existing.kind !== PROBLEM_REPORT_PROPOSAL_KIND || !hasBotProposalRef) {
        throw new Error("This proposal is unavailable.");
      }
      const verified = await hasBotProposalRef(chat.botId, proposalId, chatId);
      if (!verified) {
        throw new Error("This proposal does not belong to the active chat.");
      }
    } else {
      const referenced = chat.messages.some((message) =>
        parseAppProposalRefs(message.appProposals)?.some((ref) => ref.id === proposalId),
      );
      if (!referenced) {
        throw new Error("This proposal does not belong to the active chat.");
      }
    }
    if (
      existing &&
      persistedChatWorkspaceId(existing.workspaceId) !== persistedChatWorkspaceId(chat.workspaceId)
    ) {
      throw new Error("This chat's workspace changed. Ask for a fresh proposal.");
    }
    return { owner, chatId, ...(chat.workspaceId ? { workspaceId: chat.workspaceId } : {}) };
  }

  ipc.handle("appProposals:get", async (event, chatId: unknown, proposalIdRaw: unknown) => {
    const proposalId = asString(proposalIdRaw, "proposalId");
    await assertOwnedProposal(event, chatId, proposalId);
    return proposals.get(proposalId);
  });

  ipc.handle("appProposals:respond", async (event, chatId: unknown, rawInput: unknown) => {
    const input = parseAppProposalDecisionInput(rawInput);
    const {
      owner,
      chatId: ownedChatId,
      workspaceId,
    } = await assertOwnedProposal(event, chatId, input.proposalId);
    return proposals.respond(input, {
      isCurrent: () => !owner.isDestroyed(),
      expectedChatId: ownedChatId,
      ...(workspaceId ? { expectedWorkspaceId: workspaceId } : {}),
    });
  });
}
