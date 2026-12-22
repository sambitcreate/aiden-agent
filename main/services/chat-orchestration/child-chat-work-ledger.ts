// Tracks owned background work and unattended wake-up turns for lead-started
// child chats so `ChildChats` can hold completion until asynchronous work
// settles and tear down the full owned subtree on stop.
//
// Electron-free so unit tests and production main share the exact same
// blocking-work and teardown rules.

import type { BackgroundJobView } from "../../../renderer/shared/background-jobs.js";
import {
  isSubagentRunStateTerminal,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import type { HostRunOrigin, HostRunState, HostRunSummary } from "../host-run-registry.js";
import type { BackgroundSubagentRunV2 } from "../subagents/background-lifecycle-v2.js";
import type { ChatLinkRunEnd } from "./links.js";

export interface ChildChatActiveRun {
  runId: string;
  chatId: string;
  state: HostRunState;
  origin?: HostRunOrigin;
}

export type ChildChatWorkChangeEvent =
  | {
      kind: "run";
      chatId: string;
      runId: string;
      state: HostRunState;
      origin?: HostRunOrigin;
      removed: boolean;
    }
  | {
      kind: "work";
      chatId: string;
    };

export interface ChildChatWorkLedger {
  /** Whether `chatId` still has non-persistent blocking work or an active wake-up turn. */
  hasBlockingWork(chatId: string): Promise<boolean>;
  /** The active (non-terminal) host run for `chatId`, if any. */
  activeRunForChat(chatId: string): ChildChatActiveRun | undefined;
  /** The current host run summary for `runId` (active or recently terminal), if any. */
  runSummary?(runId: string): ChildChatActiveRun | undefined;
  /** Subscribes to run, subagent, notice, and background-job state transitions. */
  subscribe(listener: (event: ChildChatWorkChangeEvent) => void): () => void;
  /**
   * Tears down any active wake-up turn and all owned background work for `chatId`
   * (background subagents, pending subagent notices, and background jobs).
   * Returns true if any active turn or owned background work was stopped.
   */
  stopChatWork(chatId: string, options?: { activeRunId?: string }): Promise<boolean>;
}

export interface ChildChatWorkLedgerDeps {
  listSubagentRunsForChat(chatId: string): Promise<readonly BackgroundSubagentRunV2[]>;
  hasPendingSubagentNotice(chatId: string): boolean;
  hasPendingNoticeDelivery(chatId: string): boolean;
  listBackgroundJobs(chatId: string): readonly BackgroundJobView[];
  currentHostRunForChat(chatId: string): HostRunSummary | undefined;
  hostRunSummary?(runId: string): HostRunSummary | undefined;
  onHostRunChange(listener: (summary: HostRunSummary, removed: boolean) => void): () => void;
  onSubagentSnapshot(listener: (snapshot: SubagentRunSnapshotV2) => void): () => void;
  onSubagentNoticeChange?(listener: (chatId: string) => void): () => void;
  onNoticeDeliveryChange?(listener: (chatId: string) => void): () => void;
  onBackgroundJobsChange(listener: (chatId: string) => void): () => void;
  cancelHostRun(runId: string): boolean | Promise<boolean>;
  stopSubagentRun(scope: { chatId: string; workspaceId: string }, runId: string): Promise<boolean>;
  markSubagentStoppedByCaller(
    scope: { chatId: string; workspaceId: string },
    runId: string,
  ): Promise<void>;
  abortChatSubagents(chatId: string): void;
  stopBackgroundJobsForChat(chatId: string): Promise<void>;
}

export function isTerminalHostRunState(state: HostRunState): boolean {
  return state === "done" || state === "failed" || state === "cancelled";
}

export function hostRunEnd(state: HostRunState): ChatLinkRunEnd | undefined {
  switch (state) {
    case "done":
      return "done";
    case "cancelled":
      return "stopped";
    case "failed":
      return "failed";
    default:
      return undefined;
  }
}

function toActiveRun(summary: HostRunSummary): ChildChatActiveRun {
  return {
    runId: summary.runId,
    chatId: summary.chatId,
    state: summary.state,
    origin: summary.origin,
  };
}

/**
 * Whether a background job blocks child chat completion. Persistent jobs marked
 * `stopWhenChatSettles: true` (dev servers, watchers, previews) are excluded so
 * they never stall completion.
 */
export function isBlockingBackgroundJob(
  job: Pick<BackgroundJobView, "state" | "stopWhenChatSettles">,
): boolean {
  return job.state === "running" && job.stopWhenChatSettles !== true;
}

export function createChildChatWorkLedger(deps: ChildChatWorkLedgerDeps): ChildChatWorkLedger {
  const activeRunForChat = (chatId: string): ChildChatActiveRun | undefined => {
    const summary = deps.currentHostRunForChat(chatId);
    if (!summary || isTerminalHostRunState(summary.state)) return undefined;
    return toActiveRun(summary);
  };

  return {
    async hasBlockingWork(chatId: string): Promise<boolean> {
      if (activeRunForChat(chatId)) return true;
      if (deps.hasPendingNoticeDelivery(chatId)) return true;
      if (deps.hasPendingSubagentNotice(chatId)) return true;
      if (deps.listBackgroundJobs(chatId).some(isBlockingBackgroundJob)) return true;
      const runs = await deps.listSubagentRunsForChat(chatId);
      if (
        runs.some(
          (run) =>
            !isSubagentRunStateTerminal(run.snapshot.state) ||
            (run.snapshot.state !== "stopped" && run.noticeDelivered !== true),
        )
      ) {
        return true;
      }
      return false;
    },

    activeRunForChat,

    runSummary(runId: string): ChildChatActiveRun | undefined {
      const summary = deps.hostRunSummary?.(runId);
      return summary ? toActiveRun(summary) : undefined;
    },

    subscribe(listener: (event: ChildChatWorkChangeEvent) => void): () => void {
      const emit = (event: ChildChatWorkChangeEvent) => {
        try {
          listener(event);
        } catch {
          // Observer faults must not disrupt host registries or runtimes.
        }
      };
      const unsubscribes = [
        deps.onHostRunChange((summary, removed) => {
          emit({
            kind: "run",
            chatId: summary.chatId,
            runId: summary.runId,
            state: summary.state,
            origin: summary.origin,
            removed,
          });
        }),
        deps.onSubagentSnapshot((snapshot) => {
          emit({ kind: "work", chatId: snapshot.chatId });
        }),
        deps.onBackgroundJobsChange((chatId) => {
          emit({ kind: "work", chatId });
        }),
      ];
      if (deps.onSubagentNoticeChange) {
        unsubscribes.push(
          deps.onSubagentNoticeChange((chatId) => {
            emit({ kind: "work", chatId });
          }),
        );
      }
      if (deps.onNoticeDeliveryChange) {
        unsubscribes.push(
          deps.onNoticeDeliveryChange((chatId) => {
            emit({ kind: "work", chatId });
          }),
        );
      }
      return () => {
        for (const unsubscribe of unsubscribes) {
          try {
            unsubscribe();
          } catch {
            // Best-effort cleanup.
          }
        }
      };
    },

    async stopChatWork(chatId: string, options: { activeRunId?: string } = {}): Promise<boolean> {
      let stoppedAny = false;

      // 1. Cancel any active wake-up / headless host run for this chat.
      const activeRun = activeRunForChat(chatId);
      const runIdsToCancel = new Set<string>();
      if (activeRun) runIdsToCancel.add(activeRun.runId);
      if (options.activeRunId) {
        const summary = deps.hostRunSummary?.(options.activeRunId);
        if (summary && summary.chatId === chatId && !isTerminalHostRunState(summary.state)) {
          runIdsToCancel.add(summary.runId);
        }
      }
      for (const runId of runIdsToCancel) {
        const cancelled = await Promise.resolve(deps.cancelHostRun(runId)).catch(() => false);
        if (cancelled) stoppedAny = true;
      }

      // 2. Suppress completion notices and stop all owned background subagents.
      const hadPendingSubagentNotice = deps.hasPendingSubagentNotice(chatId);
      const subagentRuns = await deps.listSubagentRunsForChat(chatId).catch(() => []);
      for (const run of subagentRuns) {
        const scope = {
          chatId: run.snapshot.chatId,
          workspaceId: run.snapshot.workspaceId,
        };
        const active = !isSubagentRunStateTerminal(run.snapshot.state);
        if (active || run.noticeDelivered !== true) {
          await deps.markSubagentStoppedByCaller(scope, run.snapshot.runId).catch(() => undefined);
        }
        if (active) {
          const stopped = await deps.stopSubagentRun(scope, run.snapshot.runId).catch(() => false);
          if (stopped) stoppedAny = true;
        }
      }
      if (hadPendingSubagentNotice) stoppedAny = true;
      deps.abortChatSubagents(chatId);

      // 3. Stop all owned background_job processes (both finite and persistent).
      const hadRunningJobs = deps.listBackgroundJobs(chatId).some((job) => job.state === "running");
      if (hadRunningJobs) stoppedAny = true;
      await deps.stopBackgroundJobsForChat(chatId);

      return stoppedAny;
    },
  };
}
