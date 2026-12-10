/** Reads the rules page's rule for one call, for the workspace and Bot gates. */

import { logger } from "../../platform.js";
import {
  approvalTextRulesFor,
  resolveApprovalRule,
  type ApprovalRule,
  type ApprovalRuleDecision,
  type ApprovalRuleSubject,
} from "../../../renderer/shared/approval-rules.js";
import { configStore } from "../config-store.js";
import { resolveWorktreeSourceWorkspaceId } from "./source-workspace.js";
import { approvalRules } from "./store-main.js";

/** Resolves the root source workspace id for a managed worktree, if any. */
export async function sourceWorkspaceIdFor(workspaceId: string): Promise<string | undefined> {
  return resolveWorktreeSourceWorkspaceId(workspaceId, configStore);
}

/**
 * The decision of the rule that answers for this call, if any. A rule book
 * that can't be read exactly (it doesn't parse, or holds a version or rule
 * this release can't read) is "unreadable": every workspace call then asks
 * once in every mode, Never ask included, since a Block on any tool may be
 * the rule it can't see.
 */
export async function pageRuleFor(
  subject: ApprovalRuleSubject,
): Promise<ApprovalRuleDecision | "unreadable" | undefined> {
  try {
    let resolvedSubject = subject;
    if (subject.workspaceId !== undefined && subject.sourceWorkspaceId === undefined) {
      const sourceWorkspaceId = await sourceWorkspaceIdFor(subject.workspaceId);
      if (sourceWorkspaceId) {
        resolvedSubject = { ...subject, sourceWorkspaceId };
      }
    }
    return resolveApprovalRule(await approvalRules.list(), resolvedSubject)?.decision;
  } catch (error) {
    logger.warn("approvals", "Could not read the approval rules; asking instead.", error);
    return "unreadable";
  }
}

/** The natural-language rules that answer for this Bot; unreadable rules are reported, not skipped. */
export async function pageTextRulesFor(botId: string): Promise<ApprovalRule[]> {
  return approvalTextRulesFor(await approvalRules.list(), botId);
}
