// Shared type-only IPC contracts for Settings → Subagents → Watchdog & Verification (Slice B4).

export type SubagentWatchdogGuidanceStatus =
  | "approved"
  | "waiting-for-approval"
  | "changed"
  | "invalid";

export type SubagentWatchdogRelativePath = ".aiden/WATCHDOG.md" | "WATCHDOG.md";

export interface SubagentWatchdogGuidanceItem {
  readonly id: string;
  readonly workspaceId: string;
  readonly workspaceName: string;
  readonly workspaceRoot: string;
  readonly relativePath: SubagentWatchdogRelativePath;
  readonly status: SubagentWatchdogGuidanceStatus;
  readonly digest?: string;
  readonly preview?: string;
  readonly error?: string;
}

export interface SubagentWatchdogGuidanceListResponse {
  readonly enabled: boolean;
  readonly trustStoreError?: string;
  readonly items: readonly SubagentWatchdogGuidanceItem[];
}

export interface SubagentWatchdogApproveRequest {
  readonly workspaceId: string;
  readonly relativePath: SubagentWatchdogRelativePath;
  readonly expectedDigest: string;
}

export interface SubagentWatchdogRevokeRequest {
  readonly workspaceId: string;
  readonly relativePath: SubagentWatchdogRelativePath;
  readonly digest?: string;
}
