// A Bot's own conversation as the lead of chats it starts
// (docs/plans/bots-start-chats-plan.md, PR 1).
//
// A Bot has no project workspace: its home is private and is not a workspace
// on the list. So each chat it starts names a workspace (or an existing
// managed worktree), which must be a project folder the person allowed this
// Bot to start chats in. The chat runs under the stricter of what that
// workspace allowed at the start and the Bot's own approval mode; the
// workspace's later policy still applies on every turn, since the chat runs
// in it, and the Bot's mode narrows it again on every turn.

import {
  MAC_GRANT_CLASSES,
  type ApprovalMode,
  type WorkspaceApprovalPolicy,
} from "../../../renderer/shared/approval-mode.js";
import {
  approvalCeilingOf,
  narrowApprovalCeiling,
  type ApprovalCeiling,
} from "../approval-gate/run-approval.js";
import type { Workspace } from "../types.js";
import { ChildChatRefusal, type ChildChatLead, type ChildChatPlace } from "./child-chats.js";

/**
 * The most a Bot lets a chat it starts do: its approval mode. It adds no
 * narrowing of Mac grants or folder reach: those come from the workspace the
 * chat runs in, which the person chose for this Bot.
 */
export function botLeadCeiling(mode: ApprovalMode): ApprovalCeiling {
  return { mode, macGrants: [...MAC_GRANT_CLASSES], chatOnly: false };
}

export interface BotStartPlacePorts {
  getWorkspace(workspaceId: string): Promise<Workspace | undefined>;
  /** The workspace's approval policy now, or undefined when it is gone. */
  workspacePolicy(workspaceId: string): Promise<WorkspaceApprovalPolicy | undefined>;
  /** Whether the person lets this Bot start chats in this workspace. */
  allowed(botId: string, workspace: Workspace): Promise<boolean>;
}

/**
 * Checks a workspace a Bot named for a start. Refuses (with a sentence the
 * Bot reads) one that isn't on this Mac, isn't a project folder (a scratch or
 * No workspace chat's folder), or that the person hasn't allowed this Bot.
 */
export async function botStartPlace(
  ports: BotStartPlacePorts,
  lead: Pick<ChildChatLead, "botId" | "ceiling">,
  workspaceId: string,
): Promise<ChildChatPlace> {
  if (lead.botId === undefined)
    throw new ChildChatRefusal("Only a Bot names a workspace to start a chat in.");
  const workspace = await ports.getWorkspace(workspaceId);
  if (!workspace)
    throw new ChildChatRefusal(
      "That workspace isn't on this Mac. List the workspaces you may start chats in first.",
    );
  if (workspace.scratch === true || workspace.noWorkspace === true || !workspace.folderPath) {
    throw new ChildChatRefusal("Chats can only be started in a project folder.");
  }
  if (!(await ports.allowed(lead.botId, workspace))) {
    throw new ChildChatRefusal(
      `You may not start chats in “${workspace.name}”. Ask the person to add it in your profile under Start chats in workspaces.`,
    );
  }
  const policy = await ports.workspacePolicy(workspace.id);
  if (!policy) throw new ChildChatRefusal("That workspace is gone.");
  return {
    workspaceId: workspace.id,
    ceiling: narrowApprovalCeiling(approvalCeilingOf(policy), lead.ceiling),
  };
}
