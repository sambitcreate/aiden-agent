import type { GenerationThinkingLevel } from "./generation-thinking.js";
import type { SubagentSnapshotRole } from "./subagent-runs.js";

export type SubagentAgentSourceView = "builtin" | "user" | "project";

export type SubagentAgentStatusView =
  | "approved"
  | "waiting-for-approval"
  | "changed"
  | "invalid";

export interface SubagentAgentCapabilitiesView {
  readonly workspaceRead?: boolean;
  readonly workspaceWrite?: boolean;
  readonly shell?: boolean;
  readonly web?: boolean;
  readonly delegate?: boolean;
}

export interface SubagentAgentListingItem {
  readonly id: string;
  readonly source: SubagentAgentSourceView;
  readonly name: string;
  readonly baseRole: SubagentSnapshotRole;
  readonly description: string;
  readonly status: SubagentAgentStatusView;
  readonly shadowsBuiltin: boolean;
  readonly relativePath?: string;
  readonly workspaceId?: string;
  readonly workspaceName?: string;
  readonly workspaceRoot?: string;
  readonly digest?: string;
  readonly maxTurns?: number;
  readonly defaultContext?: "fresh" | "fork";
  readonly capabilities?: SubagentAgentCapabilitiesView;
  readonly tools?: readonly string[];
  readonly model?: string;
  readonly effort?: GenerationThinkingLevel;
  readonly memoryEnabled?: boolean;
  readonly promptBody?: string;
  readonly error?: string;
}

export interface SubagentAgentsListResponse {
  readonly enabled: boolean;
  readonly trustStoreError?: string;
  readonly agents: readonly SubagentAgentListingItem[];
}

export interface SubagentAgentApproveRequest {
  readonly source: "user" | "project";
  readonly relativePath: string;
  readonly expectedDigest: string;
  readonly workspaceId?: string;
}

export interface SubagentAgentRevokeRequest {
  readonly source: "user" | "project";
  readonly relativePath: string;
  readonly digest?: string;
  readonly workspaceId?: string;
}

/** Scope selector for profile-side per-agent memory and refinement overlays (Slice C2). */
export type SubagentAgentProfileScope =
  | { readonly kind: "user" }
  | { readonly kind: "workspace"; readonly workspaceId: string };

export interface SubagentMemoryEntryView {
  readonly id: string;
  readonly text: string;
}

export interface SubagentMemoryView {
  readonly enabled: boolean;
  readonly agentName: string;
  readonly scopeKey: string;
  readonly readable: boolean;
  readonly unreadableReason?: string;
  readonly revision: string;
  readonly entries: readonly SubagentMemoryEntryView[];
  readonly usedBytes: number;
  readonly maxBytes: number;
  readonly usedLines: number;
  readonly maxLines: number;
  readonly maxEntries: number;
  readonly updatedAt: number | null;
  readonly blockedCount: number;
}

export interface SubagentMemoryGetRequest {
  readonly agentName: string;
  readonly scope: SubagentAgentProfileScope;
}

export type SubagentMemoryEditRequest =
  | {
      readonly agentName: string;
      readonly scope: SubagentAgentProfileScope;
      readonly action: "add";
      readonly content: string;
    }
  | {
      readonly agentName: string;
      readonly scope: SubagentAgentProfileScope;
      readonly action: "update";
      readonly id: string;
      readonly content: string;
    }
  | {
      readonly agentName: string;
      readonly scope: SubagentAgentProfileScope;
      readonly action: "delete";
      readonly id: string;
    }
  | {
      readonly agentName: string;
      readonly scope: SubagentAgentProfileScope;
      readonly action: "clear";
    }
  | {
      readonly agentName: string;
      readonly scope: SubagentAgentProfileScope;
      readonly action: "restore";
      readonly texts: readonly string[];
    };

export interface SubagentMemoryEditResponse {
  readonly ok: boolean;
  readonly changed: boolean;
  readonly error?: string;
  readonly view: SubagentMemoryView;
  readonly previousTexts?: readonly string[];
}

export interface SubagentRefinementRevisionView {
  readonly revisionId: string;
  readonly createdAt: number;
  readonly summary: string;
  readonly charCount: number;
}

export interface SubagentRefinementView {
  readonly enabled: boolean;
  readonly agentName: string;
  readonly scopeKey: string;
  readonly readable: boolean;
  readonly unreadableReason?: string;
  readonly activeText: string | null;
  readonly activeRevisionId: string | null;
  readonly updatedAt: number | null;
  readonly revisions: readonly SubagentRefinementRevisionView[];
  readonly recentRunCount: number;
  readonly maxChars: number;
}

export interface SubagentRefinementGetRequest {
  readonly agentName: string;
  readonly scope: SubagentAgentProfileScope;
}

export interface SubagentRefinementSuggestRequest {
  readonly agentName: string;
  readonly scope: SubagentAgentProfileScope;
}

export interface SubagentRefinementProposal {
  readonly agentName: string;
  readonly scopeKey: string;
  readonly currentText: string | null;
  readonly proposedText: string;
  readonly rationale: string;
  readonly runCount: number;
  readonly modelLabel: string;
}

export interface SubagentRefinementApplyRequest {
  readonly agentName: string;
  readonly scope: SubagentAgentProfileScope;
  readonly text: string;
  readonly summary?: string;
}

export interface SubagentRefinementRollbackRequest {
  readonly agentName: string;
  readonly scope: SubagentAgentProfileScope;
  readonly revisionId: string;
}

export interface SubagentRefinementClearRequest {
  readonly agentName: string;
  readonly scope: SubagentAgentProfileScope;
}

export interface SubagentRefinementMutationResponse {
  readonly view: SubagentRefinementView;
  readonly previousText: string | null;
  readonly previousRevisionId: string | null;
}
