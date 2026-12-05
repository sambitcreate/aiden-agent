import { isSafeSubagentIdentifier } from "../../../renderer/shared/subagent-runs.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import { SUBAGENT_AUTHORITY_VERSION } from "./authority-v2.js";
import { normalizeSubagentModelText } from "./model-text.js";

export const MAX_SUBAGENT_MANAGEMENT_WAIT_MS = 30_000;
export const MAX_SUBAGENT_STEERING_CHARS = 8_000;

export type SubagentManagementRequestV2 =
  | { version: 2; action: "status" | "stop" | "retry" | "detach"; runId: string }
  | { version: 2; action: "wait"; runId: string; timeoutMs: number }
  | { version: 2; action: "steer" | "resume"; runId: string; instruction: string }
  | { version: 2; action: "discard_worktree"; runId: string; confirmed: true }
  | { version: 2; action: "resume_workflow"; workflowId: string };

function base(value: unknown): Record<string, unknown> {
  if (!isRecord(value) || value.version !== SUBAGENT_AUTHORITY_VERSION) {
    throw new Error("Invalid subagent management request.");
  }
  return value;
}

function parseManagementInstruction(value: unknown): string | undefined {
  if (
    typeof value !== "string" ||
    value.trim().length === 0 ||
    value.length > MAX_SUBAGENT_STEERING_CHARS ||
    value.includes("\0")
  ) {
    return undefined;
  }
  const normalized = normalizeSubagentModelText(value);
  if (normalized.trim().length === 0 || normalized.length > MAX_SUBAGENT_STEERING_CHARS) {
    return undefined;
  }
  return normalized;
}

export function parseSubagentManagementRequestV2(value: unknown): SubagentManagementRequestV2 {
  const request = base(value);
  if (
    request.action === "resume_workflow" &&
    hasExactKeys(request, ["version", "action", "workflowId"]) &&
    isSafeSubagentIdentifier(request.workflowId)
  ) {
    return {
      version: SUBAGENT_AUTHORITY_VERSION,
      action: "resume_workflow",
      workflowId: request.workflowId,
    };
  }
  if (!isSafeSubagentIdentifier(request.runId)) {
    throw new Error("Invalid subagent management request.");
  }
  if (
    (request.action === "status" ||
      request.action === "stop" ||
      request.action === "retry" ||
      request.action === "detach") &&
    hasExactKeys(request, ["version", "action", "runId"])
  ) {
    return {
      version: SUBAGENT_AUTHORITY_VERSION,
      action: request.action,
      runId: request.runId as string,
    };
  }
  if (
    request.action === "wait" &&
    hasExactKeys(request, ["version", "action", "runId", "timeoutMs"]) &&
    Number.isSafeInteger(request.timeoutMs) &&
    (request.timeoutMs as number) >= 0 &&
    (request.timeoutMs as number) <= MAX_SUBAGENT_MANAGEMENT_WAIT_MS
  ) {
    return {
      version: SUBAGENT_AUTHORITY_VERSION,
      action: "wait",
      runId: request.runId as string,
      timeoutMs: request.timeoutMs as number,
    };
  }
  if (
    (request.action === "steer" || request.action === "resume") &&
    hasExactKeys(request, ["version", "action", "runId", "instruction"])
  ) {
    const instruction = parseManagementInstruction(request.instruction);
    if (!instruction) {
      throw new Error("Invalid subagent management instruction.");
    }
    return {
      version: SUBAGENT_AUTHORITY_VERSION,
      action: request.action,
      runId: request.runId as string,
      instruction,
    };
  }
  if (
    request.action === "discard_worktree" &&
    hasExactKeys(request, ["version", "action", "runId", "confirmed"]) &&
    request.confirmed === true
  ) {
    return {
      version: SUBAGENT_AUTHORITY_VERSION,
      action: "discard_worktree",
      runId: request.runId as string,
      confirmed: true,
    };
  }
  throw new Error("Invalid subagent management request fields.");
}
