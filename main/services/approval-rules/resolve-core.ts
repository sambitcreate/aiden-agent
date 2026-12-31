/** Pure page-rule resolution with managed-worktree source workspace lookup. */

import {
  resolveApprovalRule,
  type ApprovalRule,
  type ApprovalRuleDecision,
  type ApprovalRuleSubject,
} from "../../../renderer/shared/approval-rules.js";
import type { WorktreeSourceWorkspaceResolution } from "./source-workspace.js";

export type PageRuleDecision = ApprovalRuleDecision | "unreadable" | undefined;

/**
 * Resolves the rules-page decision for one call, attaching a managed
 * worktree's root source workspace when needed. A worktree whose root cannot
 * be resolved fails closed as "unreadable" (asking, never silently running as
 * if the root had no rules), since that root may hold a Block.
 */
export async function resolvePageRuleWithSource(
  rules: readonly ApprovalRule[],
  subject: ApprovalRuleSubject,
  resolveSourceWorkspace: (workspaceId: string) => Promise<WorktreeSourceWorkspaceResolution>,
): Promise<PageRuleDecision> {
  let resolvedSubject = subject;
  if (subject.workspaceId !== undefined && subject.sourceWorkspaceId === undefined) {
    const source = await resolveSourceWorkspace(subject.workspaceId);
    if (source.status === "unresolved") return "unreadable";
    if (source.status === "resolved") {
      resolvedSubject = { ...subject, sourceWorkspaceId: source.workspaceId };
    }
  }
  return resolveApprovalRule(rules, resolvedSubject)?.decision;
}
