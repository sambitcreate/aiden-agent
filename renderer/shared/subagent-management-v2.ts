import { hasExactKeys, isRecord } from "../../main/shared/guards.js";
import { sanitizeSubagentSnapshotText } from "./subagent-safe-text.js";
import {
  isSafeSubagentIdentifier,
  parseSubagentRunSnapshotV2,
  parseSubagentWorktreeSummary,
  type SubagentRunSnapshotV2,
  type SubagentWorktreeSummary,
} from "./subagent-runs";

export const MAX_SUBAGENT_MANAGEMENT_INSTRUCTION_CHARS = 8_000;

export type SubagentManagementRequestV2 =
  | { version: 2; action: "status" | "stop" | "retry" | "detach"; runId: string }
  | { version: 2; action: "wait"; runId: string; timeoutMs: number }
  | { version: 2; action: "steer" | "resume"; runId: string; instruction: string }
  | { version: 2; action: "discard_worktree"; runId: string; confirmed: true }
  | { version: 2; action: "resume_workflow"; workflowId: string };

export type SubagentManagementResultV2 =
  | { version: 2; action: "status"; snapshot: SubagentRunSnapshotV2 }
  | {
      version: 2;
      action: "wait";
      snapshot: SubagentRunSnapshotV2;
      timedOut: boolean;
    }
  | {
      version: 2;
      action: "stop";
      snapshot: SubagentRunSnapshotV2;
      changed: boolean;
    }
  | {
      version: 2;
      action: "retry";
      sourceSnapshot: SubagentRunSnapshotV2;
      snapshot: SubagentRunSnapshotV2;
    }
  | { version: 2; action: "steer"; snapshot: SubagentRunSnapshotV2 }
  | {
      version: 2;
      action: "resume";
      sourceSnapshot: SubagentRunSnapshotV2;
      snapshot: SubagentRunSnapshotV2;
    }
  | {
      version: 2;
      action: "detach";
      sourceSnapshot: SubagentRunSnapshotV2;
      snapshot: SubagentRunSnapshotV2;
    }
  | {
      version: 2;
      action: "discard_worktree";
      snapshot: SubagentRunSnapshotV2;
      worktreeSummary: SubagentWorktreeSummary;
    }
  | {
      version: 2;
      action: "resume_workflow";
      workflowId: string;
      status: "resumed" | "needs_attention";
      reusedStepsCount: number;
      nextResumeChainDepth: number;
      pendingApprovalReason?: string;
    };

/** Parse every main response again before it enters renderer state. */
export function parseSubagentManagementResultV2(
  value: unknown,
): SubagentManagementResultV2 | undefined {
  if (!isRecord(value) || value.version !== 2 || typeof value.action !== "string") {
    return undefined;
  }
  if (
    value.action === "resume_workflow" &&
    hasExactKeys(
      value,
      ["version", "action", "workflowId", "status", "reusedStepsCount", "nextResumeChainDepth"],
      ["pendingApprovalReason"],
    )
  ) {
    if (
      !isSafeSubagentIdentifier(value.workflowId) ||
      (value.status !== "resumed" && value.status !== "needs_attention") ||
      typeof value.reusedStepsCount !== "number" ||
      !Number.isSafeInteger(value.reusedStepsCount) ||
      value.reusedStepsCount < 0 ||
      value.reusedStepsCount > 64 ||
      typeof value.nextResumeChainDepth !== "number" ||
      !Number.isSafeInteger(value.nextResumeChainDepth) ||
      value.nextResumeChainDepth < 1 ||
      value.nextResumeChainDepth > 16
    ) {
      return undefined;
    }
    const reason = value.pendingApprovalReason;
    if (
      reason !== undefined &&
      (typeof reason !== "string" ||
        reason.length === 0 ||
        reason.length > 240 ||
        sanitizeSubagentSnapshotText(reason) !== reason)
    ) {
      return undefined;
    }
    return {
      version: 2,
      action: "resume_workflow",
      workflowId: value.workflowId,
      status: value.status,
      reusedStepsCount: value.reusedStepsCount,
      nextResumeChainDepth: value.nextResumeChainDepth,
      ...(reason !== undefined ? { pendingApprovalReason: reason } : {}),
    };
  }
  const snapshot = parseSubagentRunSnapshotV2(value.snapshot);
  if (!snapshot) return undefined;
  if (
    (value.action === "status" || value.action === "steer") &&
    hasExactKeys(value, ["version", "action", "snapshot"])
  ) {
    return { version: 2, action: value.action, snapshot };
  }
  if (
    value.action === "wait" &&
    hasExactKeys(value, ["version", "action", "snapshot", "timedOut"]) &&
    typeof value.timedOut === "boolean"
  ) {
    return { version: 2, action: "wait", snapshot, timedOut: value.timedOut };
  }
  if (
    value.action === "stop" &&
    hasExactKeys(value, ["version", "action", "snapshot", "changed"]) &&
    typeof value.changed === "boolean"
  ) {
    return { version: 2, action: "stop", snapshot, changed: value.changed };
  }
  if (
    value.action === "retry" &&
    hasExactKeys(value, ["version", "action", "sourceSnapshot", "snapshot"])
  ) {
    const sourceSnapshot = parseSubagentRunSnapshotV2(value.sourceSnapshot);
    if (
      !sourceSnapshot ||
      snapshot.runId === sourceSnapshot.runId ||
      snapshot.retryOfRunId !== sourceSnapshot.runId ||
      snapshot.chatId !== sourceSnapshot.chatId ||
      snapshot.workspaceId !== sourceSnapshot.workspaceId
    ) {
      return undefined;
    }
    return { version: 2, action: "retry", sourceSnapshot, snapshot };
  }
  if (
    value.action === "resume" &&
    hasExactKeys(value, ["version", "action", "sourceSnapshot", "snapshot"])
  ) {
    const sourceSnapshot = parseSubagentRunSnapshotV2(value.sourceSnapshot);
    if (
      !sourceSnapshot ||
      snapshot.runId === sourceSnapshot.runId ||
      snapshot.execution !== "background" ||
      snapshot.chatId !== sourceSnapshot.chatId ||
      snapshot.workspaceId !== sourceSnapshot.workspaceId
    ) {
      return undefined;
    }
    return { version: 2, action: "resume", sourceSnapshot, snapshot };
  }
  if (
    value.action === "detach" &&
    hasExactKeys(value, ["version", "action", "sourceSnapshot", "snapshot"])
  ) {
    const sourceSnapshot = parseSubagentRunSnapshotV2(value.sourceSnapshot);
    if (
      !sourceSnapshot ||
      snapshot.runId === sourceSnapshot.runId ||
      sourceSnapshot.execution !== "foreground" ||
      snapshot.execution !== "background" ||
      snapshot.chatId !== sourceSnapshot.chatId ||
      snapshot.workspaceId !== sourceSnapshot.workspaceId
    ) {
      return undefined;
    }
    return { version: 2, action: "detach", sourceSnapshot, snapshot };
  }
  if (
    value.action === "discard_worktree" &&
    hasExactKeys(value, ["version", "action", "snapshot", "worktreeSummary"])
  ) {
    const worktreeSummary = parseSubagentWorktreeSummary(value.worktreeSummary);
    if (!worktreeSummary || worktreeSummary.disposition !== "discarded") {
      return undefined;
    }
    return { version: 2, action: "discard_worktree", snapshot, worktreeSummary };
  }
  return undefined;
}
