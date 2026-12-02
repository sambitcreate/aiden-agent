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
