import {
  SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT,
  SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT,
  SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT,
  isSubagentRunGrantApprovalDetails,
  type SubagentRunGrantApprovalDetails,
} from "../../../renderer/shared/assistant.js";
import { subagentPendingQuestionActivity } from "../../../renderer/shared/subagent-runs.js";
import type { ToolApprovalPrompt } from "../tool-approval.js";
import type { Workspace, WorkspacePermission } from "../types.js";
import { SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS, SubagentRunGrantV2 } from "./approval-v2.js";
import type { SubagentAuthorityV2 } from "./authority-v2.js";
import { approvalDisplayLabel } from "./subagent-workspace-write.js";

export { SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS };

export type SubagentApprovalRequester = (
  descriptor: Omit<ToolApprovalPrompt, "approvalId">,
  signal: AbortSignal | undefined,
  ownerDocumentId: string,
) => Promise<boolean>;

export interface PrepareHybridBackgroundRunGrantsInput {
  readonly authority: SubagentAuthorityV2;
  readonly effectivePermission: WorkspacePermission;
  readonly workspace: Workspace;
  readonly childLabel: string;
  readonly requestApproval?: SubagentApprovalRequester;
  readonly runSignal?: AbortSignal;
  readonly now?: () => number;
}

export interface HybridBackgroundRunGrants {
  readonly writeRunGrant?: SubagentRunGrantV2;
  readonly shellRunGrant?: SubagentRunGrantV2;
  readonly writeGranted: boolean;
  readonly shellGranted: boolean;
  revokeAll(): void;
}

function assertBackgroundGrantAuthority(authority: SubagentAuthorityV2): void {
  if (
    authority.execution !== "background" ||
    authority.depth !== 1 ||
    authority.parentRunId !== undefined ||
    authority.capabilities.delegation === true
  ) {
    throw new Error(
      "Hybrid background run grants require a depth-1 non-delegating background authority.",
    );
  }
}

function buildRunGrantDetails(
  lane: "write" | "shell",
  authority: SubagentAuthorityV2,
  workspace: Workspace,
  childLabel: string,
): SubagentRunGrantApprovalDetails {
  const worktree = workspace.managedWorktree;
  const details: SubagentRunGrantApprovalDetails = {
    kind: "subagent-run-grant",
    lane,
    runId: authority.runId,
    childLabel: approvalDisplayLabel(
      childLabel,
      SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT,
      "Subagent",
    ),
    workspaceLabel: approvalDisplayLabel(
      workspace.name,
      SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT,
      "Workspace",
    ),
    worktreeLabel: worktree
      ? approvalDisplayLabel(
          worktree.branch,
          SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT,
          "Managed worktree",
        )
      : null,
    isManagedWorktree: Boolean(worktree),
    workspaceRevisionPrefix: authority.workspaceRevision.slice(0, 12),
    fullHostAccess: lane === "shell",
    noRollback: lane === "shell",
  };
  if (!isSubagentRunGrantApprovalDetails(details)) {
    throw new Error(`Invalid subagent ${lane} run-grant approval details.`);
  }
  return details;
}

/**
 * Owner-locked D3 Hybrid upfront run-grant preparation for background runs:
 * - Under `Full` permission: mints in-memory pre-granted per-lane `SubagentRunGrantV2`
 *   instances bound to `subagentAuthorityDigestV2(authority)` with zero prompt.
 * - Under `Ask` permission: requests separate upfront per-lane `SubagentRunGrantV2`
 *   cards (one for write, one for shell) before detaching. Denying a lane leaves
 *   that lane terminally `"denied"` (never falls back to `Full` or borrows the other lane).
 * - Under `None` permission: grants nothing.
 */
export async function prepareHybridBackgroundRunGrants(
  input: PrepareHybridBackgroundRunGrantsInput,
): Promise<HybridBackgroundRunGrants> {
  assertBackgroundGrantAuthority(input.authority);
  const now = input.now ?? Date.now;
  const permission = input.effectivePermission;
  if (permission === "none") {
    return {
      writeGranted: false,
      shellGranted: false,
      revokeAll: () => {},
    };
  }

  let writeRunGrant: SubagentRunGrantV2 | undefined;
  let shellRunGrant: SubagentRunGrantV2 | undefined;
  let writeGranted = false;
  let shellGranted = false;

  if (input.authority.capabilities.workspaceWrite) {
    // Bind the grant to the background authority's own lifetime (expiry + explicit
    // revokeAll), NEVER the parent turn's foreground signal: stopping the parent
    // turn after launch must not invalidate an approved background grant mid-flight.
    // `input.runSignal` cancels only the pre-launch approval prompt below.
    writeRunGrant = new SubagentRunGrantV2(input.authority, permission, undefined, now);
    if (permission === "full") {
      writeGranted = writeRunGrant.valid(input.authority, "full");
    } else if (input.requestApproval && !input.runSignal?.aborted) {
      const details = buildRunGrantDetails(
        "write",
        input.authority,
        input.workspace,
        input.childLabel,
      );
      writeGranted = await writeRunGrant.ensure(input.authority, "ask", () =>
        input.requestApproval!(
          {
            streamId: input.authority.generationId,
            toolCallId: `grant-write-${input.authority.runId}`,
            toolName: "write_file",
            summary: `Allow background writes for ${input.childLabel}`,
            details,
          },
          input.runSignal,
          input.authority.ownerDocumentId,
        ),
      );
    }
  }

  if (input.authority.capabilities.shell) {
    shellRunGrant = new SubagentRunGrantV2(input.authority, permission, undefined, now);
    if (permission === "full") {
      shellGranted = shellRunGrant.valid(input.authority, "full");
    } else if (input.requestApproval && !input.runSignal?.aborted) {
      const details = buildRunGrantDetails(
        "shell",
        input.authority,
        input.workspace,
        input.childLabel,
      );
      shellGranted = await shellRunGrant.ensure(input.authority, "ask", () =>
        input.requestApproval!(
          {
            streamId: input.authority.generationId,
            toolCallId: `grant-shell-${input.authority.runId}`,
            toolName: "run_command",
            summary: `Allow background shell commands for ${input.childLabel}`,
            details,
          },
          input.runSignal,
          input.authority.ownerDocumentId,
        ),
      );
    }
  }

  return {
    ...(writeRunGrant ? { writeRunGrant } : {}),
    ...(shellRunGrant ? { shellRunGrant } : {}),
    writeGranted,
    shellGranted,
    revokeAll: () => {
      writeRunGrant?.revoke();
      shellRunGrant?.revoke();
    },
  };
}

export interface WrapBackgroundNeedsAttentionApprovalInput {
  readonly requestApproval: SubagentApprovalRequester;
  readonly onNeedsAttention: (activity: string) => Promise<void> | void;
  readonly onResumed: () => Promise<void> | void;
  readonly withoutInferenceLease?: <T>(operation: () => Promise<T>) => Promise<T>;
  readonly pauseDeadline?: () => void;
  readonly resumeDeadline?: () => void;
  readonly timeoutMs?: number;
}

/**
 * Wrap a mid-run approval requester for background subagents (D3):
 * 1. Transitions durable run state `running -> needs_attention` with a bounded
 *    redacted single-line activity (`subagentPendingQuestionActivity`).
 * 2. Pauses the child's active deadline timer.
 * 3. Yields the inference concurrency slot via `withoutInferenceLease` (eliminating
 *    `local: 1` deadlock while awaiting human approval).
 * 4. Enforces the 30-minute timeout (and immediate abort on `signal`).
 * 5. Restores deadline timer and transitions `needs_attention -> running` on settle.
 */
export function wrapBackgroundNeedsAttentionApproval(
  input: WrapBackgroundNeedsAttentionApprovalInput,
): SubagentApprovalRequester {
  const timeoutMs =
    typeof input.timeoutMs === "number" && Number.isFinite(input.timeoutMs) && input.timeoutMs > 0
      ? Math.min(Math.floor(input.timeoutMs), SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS)
      : SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS;

  return async (descriptor, callerSignal, ownerDocumentId): Promise<boolean> => {
    if (callerSignal?.aborted) return false;
    const activity = subagentPendingQuestionActivity(
      descriptor.summary ? `Waiting for approval: ${descriptor.summary}` : "Waiting for approval.",
    );
    const timeoutController = new AbortController();
    const combinedSignal = callerSignal
      ? AbortSignal.any([callerSignal, timeoutController.signal])
      : timeoutController.signal;

    let timer: ReturnType<typeof setTimeout> | undefined;
    let enteredNeedsAttention = false;
    let deadlinePaused = false;

    const runApproval = async (): Promise<boolean> => {
      try {
        await input.onNeedsAttention(activity);
        enteredNeedsAttention = true;
      } catch {
        // If run already terminalized/stopped, fail closed without prompting.
        return false;
      }
      if (combinedSignal.aborted) return false;

      input.pauseDeadline?.();
      deadlinePaused = true;

      let onAbort: (() => void) | undefined;
      try {
        return await Promise.race([
          input.requestApproval(descriptor, combinedSignal, ownerDocumentId).catch(() => false),
          new Promise<boolean>((resolve) => {
            if (combinedSignal.aborted) {
              resolve(false);
              return;
            }
            onAbort = () => resolve(false);
            combinedSignal.addEventListener("abort", onAbort, { once: true });
          }),
          new Promise<boolean>((resolve) => {
            timer = setTimeout(() => {
              if (!timeoutController.signal.aborted) {
                timeoutController.abort(new Error("Background approval timed out."));
              }
              resolve(false);
            }, timeoutMs);
          }),
        ]);
      } finally {
        if (onAbort) combinedSignal.removeEventListener("abort", onAbort);
        if (timer) clearTimeout(timer);
        if (deadlinePaused) {
          deadlinePaused = false;
          input.resumeDeadline?.();
        }
        if (enteredNeedsAttention && !callerSignal?.aborted) {
          await Promise.resolve(input.onResumed()).catch(() => undefined);
        }
      }
    };

    if (input.withoutInferenceLease) {
      return input.withoutInferenceLease(runApproval);
    }
    return runApproval();
  };
}
