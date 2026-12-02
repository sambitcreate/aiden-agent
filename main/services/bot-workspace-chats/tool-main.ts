// Production wiring of the `workspace_chats` Bot tool (docs/bots-start-chats.md).

import { chatStore } from "../chat-store.js";
import { configStore } from "../config-store.js";
import type { BotToolCandidate, BotLiveApproval } from "../bot-runtime/bot-tool-assembly.js";
import type { BotToolCallCheck } from "../bot-runtime/bot-extension.js";
import type { Workspace } from "../types.js";
import { botChatPlaceApproval } from "./places.js";
import { botChatPlaces, botWorkspaceChatsEnabled, isProjectWorkspace } from "./places-main.js";
import { botWorkspaceChatsApproval, botWorkspaceChatsCandidate } from "./candidate.js";
import {
  BotChatStartCards,
  type BotWorkspaceChatsDeps,
  type BotWorkspaceChatsPlace,
} from "./tool.js";

/**
 * Each Bot's own record of what its cards named: a provider's call id is
 * only unique within one conversation, so another Bot's call reusing it can
 * never satisfy this Bot's start.
 */
const cardsByBot = new Map<string, BotChatStartCards>();
function cardsFor(botId: string): BotChatStartCards {
  let cards = cardsByBot.get(botId);
  if (!cards) cardsByBot.set(botId, (cards = new BotChatStartCards()));
  return cards;
}

/** The approval this Bot's list gives a project workspace id now, or undefined. */
async function approvalOf(botId: string, workspaceId: string, workspaces?: readonly Workspace[]) {
  const all = workspaces ?? (await configStore.listWorkspaces());
  const workspace = all.find((candidate) => candidate.id === workspaceId);
  if (!workspace || !isProjectWorkspace(workspace)) return undefined;
  return botChatPlaceApproval(await botChatPlaces.list(botId), workspace, all);
}

/** Whether the person lets this Bot start chats in this workspace now (the started-chat core's place check). */
export async function botMayStartChatsIn(botId: string, workspace: Workspace): Promise<boolean> {
  return (await approvalOf(botId, workspace.id)) !== undefined;
}

/** What `places` shows: each allowed workspace with its managed worktrees. */
async function placesFor(botId: string): Promise<BotWorkspaceChatsPlace[]> {
  const [places, workspaces] = await Promise.all([
    botChatPlaces.list(botId),
    configStore.listWorkspaces(),
  ]);
  return places.flatMap((place) => {
    const workspace = workspaces.find((candidate) => candidate.id === place.workspaceId);
    if (!workspace || !isProjectWorkspace(workspace) || workspace.managedWorktree) return [];
    const worktrees = workspaces
      .filter((candidate) => candidate.managedWorktree?.repositoryPath === workspace.folderPath)
      .map((candidate) => ({ id: candidate.id, branch: candidate.managedWorktree!.branch }));
    return [{ id: workspace.id, name: workspace.name, approval: place.approval, worktrees }];
  });
}

async function childChats() {
  return (await import("../chat-orchestration/child-chats-main.js")).childChats;
}

/**
 * The tool for this Bot, led by its own conversation, while "Chats can start
 * other chats" is on and the host can run started chats.
 */
export async function botWorkspaceChatsOffer(
  botId: string,
  leadChatId: string,
): Promise<BotToolCandidate | undefined> {
  if (!(await botWorkspaceChatsEnabled())) return undefined;
  const chats = await childChats();
  const deps: BotWorkspaceChatsDeps = {
    leadChatId,
    childChats: chats,
    places: () => placesFor(botId),
    approvalOf: (workspaceId) => approvalOf(botId, workspaceId),
    approvalOfChat: async (chatId) => {
      const workspaceId = (await chatStore.getMeta(chatId))?.workspaceId;
      return workspaceId ? approvalOf(botId, workspaceId) : undefined;
    },
    started: (chatId) =>
      void import("../chat-orchestration/child-chats-main.js").then(({ leadChatResumed }) =>
        leadChatResumed(chatId),
      ),
    cards: cardsFor(botId),
  };
  return botWorkspaceChatsCandidate(deps);
}

/** The card a start shows, if any (`BotToolSources.approvalFor`). */
export async function botWorkspaceChatsApprovalFor(
  botId: string,
  call: BotToolCallCheck,
): Promise<BotLiveApproval> {
  const workspaces = await configStore.listWorkspaces();
  return botWorkspaceChatsApproval(call, {
    approvalOf: (workspaceId) => approvalOf(botId, workspaceId, workspaces),
    nameOf: async (workspaceId) =>
      workspaces.find((workspace) => workspace.id === workspaceId)?.name,
    cards: cardsFor(botId),
  });
}
