// Offering `workspace_chats` to a Bot, and the card a start shows
// (docs/bots-start-chats.md).

import type { BotToolCandidate, BotLiveApproval } from "../bot-runtime/bot-tool-assembly.js";
import type { BotToolCallCheck } from "../bot-runtime/bot-extension.js";
import { botTurnAttended } from "../bot-runtime/bot-tool-policy.js";
import type { BotChatPlaceApproval } from "../../../renderer/shared/bot-workspace-chats.js";
import {
  botChatCardKey,
  createBotWorkspaceChatsTool,
  type BotChatStartCards,
  type BotWorkspaceChatsDeps,
} from "./tool.js";

/**
 * One fixed declaration for every Bot while "Chats can start other chats" is
 * on: the workspaces are read by `places`, never put in the description, so
 * changing a Bot's list leaves its tool list (and its prompt cache) alone. A
 * start creates chats and turns, so an interrupted call is never replayed.
 */
export function botWorkspaceChatsCandidate(deps: BotWorkspaceChatsDeps): BotToolCandidate {
  return {
    tool: createBotWorkspaceChatsTool(deps),
    replay: "unsafe",
    bind: (call) => createBotWorkspaceChatsTool(deps, call),
  };
}

export interface BotWorkspaceChatsApprovalDeps {
  /** The approval for a workspace id, or undefined when the Bot may not start chats there. */
  approvalOf(workspaceId: string): Promise<BotChatPlaceApproval | undefined>;
  /** A workspace's name for the card. */
  nameOf(workspaceId: string): Promise<string | undefined>;
  /** Where the card's places are kept for the start to check. */
  cards: BotChatStartCards;
}

/**
 * Whether a call needs the person's OK, and what the card says. Only `start`
 * can, and only on a turn the person can answer, when some workspace it names
 * is set to Ask each time. On a turn nobody can answer, the tool itself
 * refuses those chats, so no card is left waiting. A workspace the Bot may
 * not use shows no card either: the start refuses it.
 */
export async function botWorkspaceChatsApproval(
  call: Pick<BotToolCallCheck, "args" | "requestIds" | "callId" | "approvalProbe" | "taskId">,
  deps: BotWorkspaceChatsApprovalDeps,
): Promise<BotLiveApproval> {
  const args = call.args as { action?: unknown; chats?: unknown } | undefined;
  if (args?.action !== "start" || !Array.isArray(args.chats)) return { approval: null };
  if (!botTurnAttended(call.requestIds ?? [])) return { approval: null };
  const asks: string[] = [];
  const asked: string[] = [];
  for (const entry of args.chats as Array<Record<string, unknown>>) {
    if (typeof entry?.place !== "string") continue;
    if ((await deps.approvalOf(entry.place)) !== "ask") continue;
    asked.push(entry.place);
    const name = (await deps.nameOf(entry.place)) ?? "a workspace";
    const where = entry.worktree === "new" ? `a new worktree of ${name}` : name;
    asks.push(`“${typeof entry.title === "string" ? entry.title : "A chat"}” in ${where}`);
  }
  // A pure probe shows no card, so it names nothing the start may rely on.
  if (!call.approvalProbe) deps.cards.record(botChatCardKey(call.taskId, call.callId), asked);
  if (asks.length === 0) return { approval: null };
  // The person chose Ask each time: the card shows in every approval mode, with no Always.
  return {
    approval: {
      summary: `Start ${asks.length === 1 ? "a chat" : `${asks.length} chats`}: ${asks.join("; ")}`,
    },
    explicitOnly: true,
  };
}
