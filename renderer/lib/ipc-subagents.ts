import { invoke } from "./ipc-bridge";
import {
  parseSubagentPendingEscalationView,
  type SubagentEscalationAnswerRequest,
  type SubagentEscalationAnswerResult,
  type SubagentPendingEscalationView,
} from "../shared/subagent-escalations";
import {
  parseSubagentManagementResultV2,
  type SubagentManagementRequestV2,
  type SubagentManagementResultV2,
} from "../shared/subagent-management-v2";
import { parseSubagentRunSnapshot, parseSubagentWorktreeSummary } from "../shared/subagent-runs";
import {
  parseSubagentHistoryDetailWithTranscript,
  type SubagentHistoryDetailWithTranscriptV1,
} from "../shared/subagent-transcript";

export interface SubagentWorktreeDiffResult {
  summary: import("../shared/subagent-runs").SubagentWorktreeSummary;
  diff: string;
  truncated: boolean;
}

export const subagentAgentsApi = {
  list: async (): Promise<import("../shared/subagent-agents").SubagentAgentsListResponse> => {
    const raw = await invoke<unknown>("subagents:agents:list");
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not read custom subagents.");
    }
    return raw as import("../shared/subagent-agents").SubagentAgentsListResponse;
  },
  approve: async (
    request: import("../shared/subagent-agents").SubagentAgentApproveRequest,
  ): Promise<import("../shared/subagent-agents").SubagentAgentsListResponse> => {
    const raw = await invoke<unknown>("subagents:agents:approve", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not approve the custom subagent.");
    }
    return raw as import("../shared/subagent-agents").SubagentAgentsListResponse;
  },
  revoke: async (
    request: import("../shared/subagent-agents").SubagentAgentRevokeRequest,
  ): Promise<import("../shared/subagent-agents").SubagentAgentsListResponse> => {
    const raw = await invoke<unknown>("subagents:agents:revoke", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not revoke the custom subagent.");
    }
    return raw as import("../shared/subagent-agents").SubagentAgentsListResponse;
  },
};

export const subagentMemoryApi = {
  get: async (
    request: import("../shared/subagent-agents").SubagentMemoryGetRequest,
  ): Promise<import("../shared/subagent-agents").SubagentMemoryView> => {
    const raw = await invoke<unknown>("subagents:memory:get", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not read subagent memory.");
    }
    return raw as import("../shared/subagent-agents").SubagentMemoryView;
  },
  edit: async (
    request: import("../shared/subagent-agents").SubagentMemoryEditRequest,
  ): Promise<import("../shared/subagent-agents").SubagentMemoryEditResponse> => {
    const raw = await invoke<unknown>("subagents:memory:edit", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not update subagent memory.");
    }
    return raw as import("../shared/subagent-agents").SubagentMemoryEditResponse;
  },
};

export const subagentRefinementsApi = {
  get: async (
    request: import("../shared/subagent-agents").SubagentRefinementGetRequest,
  ): Promise<import("../shared/subagent-agents").SubagentRefinementView> => {
    const raw = await invoke<unknown>("subagents:refinements:get", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not read subagent refinements.");
    }
    return raw as import("../shared/subagent-agents").SubagentRefinementView;
  },
  suggest: async (
    request: import("../shared/subagent-agents").SubagentRefinementSuggestRequest,
  ): Promise<import("../shared/subagent-agents").SubagentRefinementProposal> => {
    const raw = await invoke<unknown>("subagents:refinements:suggest", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not generate a refinement suggestion.");
    }
    return raw as import("../shared/subagent-agents").SubagentRefinementProposal;
  },
  apply: async (
    request: import("../shared/subagent-agents").SubagentRefinementApplyRequest,
  ): Promise<import("../shared/subagent-agents").SubagentRefinementMutationResponse> => {
    const raw = await invoke<unknown>("subagents:refinements:apply", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not apply the refinement overlay.");
    }
    return raw as import("../shared/subagent-agents").SubagentRefinementMutationResponse;
  },
  rollback: async (
    request: import("../shared/subagent-agents").SubagentRefinementRollbackRequest,
  ): Promise<import("../shared/subagent-agents").SubagentRefinementMutationResponse> => {
    const raw = await invoke<unknown>("subagents:refinements:rollback", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not roll back the refinement overlay.");
    }
    return raw as import("../shared/subagent-agents").SubagentRefinementMutationResponse;
  },
  clear: async (
    request: import("../shared/subagent-agents").SubagentRefinementClearRequest,
  ): Promise<import("../shared/subagent-agents").SubagentRefinementMutationResponse> => {
    const raw = await invoke<unknown>("subagents:refinements:clear", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not clear the refinement overlay.");
    }
    return raw as import("../shared/subagent-agents").SubagentRefinementMutationResponse;
  },
};

export const subagentWatchdogApi = {
  list: async (): Promise<
    import("../shared/subagent-watchdog").SubagentWatchdogGuidanceListResponse
  > => {
    const raw = await invoke<unknown>("subagents:watchdog:list");
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not read workspace WATCHDOG.md files.");
    }
    return raw as import("../shared/subagent-watchdog").SubagentWatchdogGuidanceListResponse;
  },
  approve: async (
    request: import("../shared/subagent-watchdog").SubagentWatchdogApproveRequest,
  ): Promise<import("../shared/subagent-watchdog").SubagentWatchdogGuidanceListResponse> => {
    const raw = await invoke<unknown>("subagents:watchdog:approve", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not approve WATCHDOG.md.");
    }
    return raw as import("../shared/subagent-watchdog").SubagentWatchdogGuidanceListResponse;
  },
  revoke: async (
    request: import("../shared/subagent-watchdog").SubagentWatchdogRevokeRequest,
  ): Promise<import("../shared/subagent-watchdog").SubagentWatchdogGuidanceListResponse> => {
    const raw = await invoke<unknown>("subagents:watchdog:revoke", request);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden could not revoke WATCHDOG.md.");
    }
    return raw as import("../shared/subagent-watchdog").SubagentWatchdogGuidanceListResponse;
  },
};

export const subagentsApi = {
  get: async (
    chatId: string,
    runId: string,
  ): Promise<SubagentHistoryDetailWithTranscriptV1 | null> =>
    parseSubagentHistoryDetailWithTranscript(
      await invoke<unknown>("subagents:get", chatId, runId),
    ) ?? null,
  list: async (
    chatId: string,
  ): Promise<import("../shared/subagent-runs").SubagentRunSnapshotV2[]> => {
    const raw = await invoke<unknown>("subagents:list", chatId);
    if (!Array.isArray(raw)) return [];
    const results: import("../shared/subagent-runs").SubagentRunSnapshotV2[] = [];
    for (const item of raw) {
      const parsed = parseSubagentRunSnapshot(item);
      if (parsed && parsed.version === 2 && parsed.chatId === chatId) {
        results.push(parsed);
      }
    }
    return results;
  },
  manage: async (
    chatId: string,
    request: SubagentManagementRequestV2,
  ): Promise<SubagentManagementResultV2> => {
    const result = parseSubagentManagementResultV2(
      await invoke<unknown>("subagents:manage", chatId, request),
    );
    if (!result || result.action !== request.action) {
      throw new Error("Aiden returned an invalid subagent control response.");
    }
    return result;
  },
  stop: (chatId: string, runId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "stop", runId }),
  steer: (chatId: string, runId: string, instruction: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "steer", runId, instruction }),
  retry: (chatId: string, runId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "retry", runId }),
  detach: (chatId: string, runId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "detach", runId }),
  discardWorktree: (chatId: string, runId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "discard_worktree", runId, confirmed: true }),
  resumeWorkflow: (chatId: string, workflowId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "resume_workflow", workflowId }),
  worktreeDiff: async (chatId: string, runId: string): Promise<SubagentWorktreeDiffResult> => {
    const raw = await invoke<unknown>("subagents:worktreeDiff", chatId, runId);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("Aiden returned an invalid worktree diff.");
    }
    const candidate = raw as Record<string, unknown>;
    const summary = parseSubagentWorktreeSummary(candidate.summary);
    if (
      !summary ||
      typeof candidate.diff !== "string" ||
      typeof candidate.truncated !== "boolean"
    ) {
      throw new Error("Aiden returned an invalid worktree diff.");
    }
    return {
      summary,
      diff: candidate.diff,
      truncated: candidate.truncated,
    };
  },
  escalations: async (chatId: string): Promise<SubagentPendingEscalationView[]> => {
    const raw = await invoke<unknown>("subagents:escalations", chatId);
    if (!Array.isArray(raw)) return [];
    const results: SubagentPendingEscalationView[] = [];
    for (const item of raw) {
      const parsed = parseSubagentPendingEscalationView(item);
      if (parsed && parsed.chatId === chatId) {
        results.push(parsed);
      }
    }
    return results;
  },
  answerEscalation: async (
    input: SubagentEscalationAnswerRequest,
  ): Promise<SubagentEscalationAnswerResult> => {
    const raw = await invoke<unknown>("subagents:answerEscalation", input);
    if (
      !raw ||
      typeof raw !== "object" ||
      Array.isArray(raw) ||
      typeof (raw as Record<string, unknown>).answered !== "boolean"
    ) {
      throw new Error("Aiden returned an invalid subagent answer response.");
    }
    return { answered: (raw as Record<string, unknown>).answered as boolean };
  },
};
