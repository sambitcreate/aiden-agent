/** Reads the rules page's rule for one call, for the workspace and Bot gates. */

import { logger } from "../../platform.js";
import {
  approvalTextRulesFor,
  type ApprovalRule,
  type ApprovalRuleSubject,
} from "../../../renderer/shared/approval-rules.js";
import { configStore } from "../config-store.js";
import { resolvePageRuleWithSource, type PageRuleDecision } from "./resolve-core.js";
import {
  resolveWorktreeSourceWorkspace,
  type WorktreeSourceWorkspaceResolution,
} from "./source-workspace.js";
import { approvalRules } from "./store-main.js";

/** Resolves the root source workspace id for a managed worktree, if any. */
export async function sourceWorkspaceIdFor(workspaceId: string): Promise<string | undefined> {
  const resolved = await resolveWorktreeSourceWorkspace(workspaceId, configStore);
  return resolved.status === "resolved" ? resolved.workspaceId : undefined;
}

/**
 * The decision of the rule that answers for this call, if any. A rule book
 * that can't be read exactly (it doesn't parse, or holds a version or rule
 * this release can't read) is "unreadable": every workspace call then asks
 * once in every mode, Never ask included, since a Block on any tool may be
 * the rule it can't see. A managed worktree whose root source workspace
 * cannot be resolved is treated the same way for the same reason.
 */
export async function pageRuleFor(
  subject: ApprovalRuleSubject,
  dependencies: {
    listRules?: () => Promise<readonly ApprovalRule[]>;
    resolveSourceWorkspace?: (workspaceId: string) => Promise<WorktreeSourceWorkspaceResolution>;
  } = {},
): Promise<PageRuleDecision> {
  try {
    const rules = await (dependencies.listRules ?? (() => approvalRules.list()))();
    return await resolvePageRuleWithSource(
      rules,
      subject,
      dependencies.resolveSourceWorkspace ??
        ((workspaceId) => resolveWorktreeSourceWorkspace(workspaceId, configStore)),
    );
  } catch (error) {
    logger.warn("approvals", "Could not read the approval rules; asking instead.", error);
    return "unreadable";
  }
}

/** The natural-language rules that answer for this Bot; unreadable rules are reported, not skipped. */
export async function pageTextRulesFor(botId: string): Promise<ApprovalRule[]> {
  return approvalTextRulesFor(await approvalRules.list(), botId);
}
