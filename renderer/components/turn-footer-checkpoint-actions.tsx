// Lazy-loaded per-turn Git checkpoint diff and rollback controls rendered inside TurnFooter.

import * as React from "react";
import { QueryClientContext } from "@tanstack/react-query";
import { Check, Copy, GitCompareArrows, RotateCcw } from "lucide-react";
import { EnvironmentPanelContext } from "./environment-panel";
import { turnCheckpointQueryKeys, turnCheckpointsApi } from "../lib/ipc-turn-checkpoints";
import { queryKeys } from "../lib/query-keys";
import type {
  CheckpointRestoreSafetyResult,
  GitTurnRollbackResult,
  TurnCheckpointSummaryV1,
} from "../shared/turn-checkpoints";

export interface TurnFooterCheckpointActionsProps {
  hasItems: boolean;
  itemsNode: React.ReactNode;
  checkpoint: TurnCheckpointSummaryV1;
  workspaceId?: string;
  chatId?: string;
  onOpenTurnDiff?: (turnId: string) => void;
  onRollbackTurn?: (turnId: string) => Promise<GitTurnRollbackResult | void>;
  onCopyReversePatch?: (turnId: string) => Promise<boolean>;
}

export default function TurnFooterCheckpointActions({
  hasItems,
  itemsNode,
  checkpoint,
  workspaceId,
  chatId,
  onOpenTurnDiff,
  onRollbackTurn,
  onCopyReversePatch,
}: TurnFooterCheckpointActionsProps) {
  const queryClient = React.useContext(QueryClientContext);
  const environmentPanel = React.useContext(EnvironmentPanelContext);
  const openTurnDiff = () => {
    if (onOpenTurnDiff) {
      onOpenTurnDiff(checkpoint.turnId);
    } else {
      environmentPanel?.openReview("turn", { turnId: checkpoint.turnId });
    }
  };
  const [confirmingRollback, setConfirmingRollback] = React.useState(false);
  const [rollingBack, setRollingBack] = React.useState(false);
  const [rolledBackLocally, setRolledBackLocally] = React.useState(false);
  const [blocked, setBlocked] = React.useState<CheckpointRestoreSafetyResult | null>(null);
  const [rollbackError, setRollbackError] = React.useState<string | null>(null);
  const [copiedPatch, setCopiedPatch] = React.useState(false);

  const isRolledBack = Boolean(checkpoint.rolledBackAt) || rolledBackLocally;
  const canRollback = Boolean(onRollbackTurn || (workspaceId && chatId));
  const canCopyReversePatch = Boolean(onCopyReversePatch || (workspaceId && chatId));

  const handleConfirmRollback = async () => {
    if (!canRollback || rollingBack) return;
    setRollingBack(true);
    setBlocked(null);
    setRollbackError(null);
    try {
      let result: GitTurnRollbackResult | void = undefined;
      if (onRollbackTurn) {
        result = await onRollbackTurn(checkpoint.turnId);
      } else if (workspaceId && chatId) {
        result = await turnCheckpointsApi.rollbackTurn(workspaceId, {
          chatId,
          turnId: checkpoint.turnId,
        });
        if (result.ok && queryClient) {
          await Promise.all([
            queryClient.invalidateQueries({ queryKey: queryKeys.gitReview(workspaceId) }),
            queryClient.invalidateQueries({
              queryKey: turnCheckpointQueryKeys.turnCheckpoints(workspaceId, chatId),
            }),
            queryClient.invalidateQueries({ queryKey: queryKeys.chat(chatId) }),
          ]);
        }
      }
      if (!result || result.ok) {
        setRolledBackLocally(true);
        setConfirmingRollback(false);
      } else if (result.blocked) {
        setBlocked(result.blocked);
        setConfirmingRollback(false);
      } else {
        setRollbackError(result.error ?? "Aiden could not roll back this turn.");
        setConfirmingRollback(false);
      }
    } catch (error) {
      setRollbackError(
        error instanceof Error ? error.message : "Aiden could not roll back this turn.",
      );
      setConfirmingRollback(false);
    } finally {
      setRollingBack(false);
    }
  };

  const handleCopyReversePatch = async () => {
    if (!canCopyReversePatch) return;
    let ok = false;
    if (onCopyReversePatch) {
      ok = await onCopyReversePatch(checkpoint.turnId);
    } else if (workspaceId && chatId) {
      try {
        const reverse = await turnCheckpointsApi.turnDiff(workspaceId, {
          chatId,
          turnId: checkpoint.turnId,
          reverse: true,
        });
        await navigator.clipboard.writeText(reverse.patch);
        ok = true;
      } catch {
        ok = false;
      }
    }
    if (ok) {
      setCopiedPatch(true);
      setTimeout(() => setCopiedPatch(false), 2_000);
    }
  };

  return (
    <div className="flex min-w-0 flex-col gap-1.5" data-turn-footer-container="true">
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        {itemsNode}
        <div
          className="flex shrink-0 items-center gap-1.5 text-mini text-tertiary tabular-nums"
          data-turn-checkpoint-actions="true"
        >
          {hasItems ? <span aria-hidden="true">·</span> : null}
          <button
            type="button"
            data-turn-footer-action="diff"
            onClick={openTurnDiff}
            className="inline-flex items-center gap-1 rounded-menu px-1.5 py-0.5 text-mini text-secondary transition-colors hover:bg-well hover:text-primary focus-visible:bg-list-selection focus-visible:outline-none"
            title={`Inspect ${checkpoint.fileCount} changed ${checkpoint.fileCount === 1 ? "file" : "files"} from this turn`}
          >
            <GitCompareArrows className="size-3" aria-hidden="true" />
            <span>
              {checkpoint.fileCount} {checkpoint.fileCount === 1 ? "file" : "files"}
            </span>
            {checkpoint.additions > 0 || checkpoint.deletions > 0 ? (
              <span className="text-tertiary">
                <span className="text-status-green">+{checkpoint.additions}</span>{" "}
                <span className="text-status-red">−{checkpoint.deletions}</span>
              </span>
            ) : null}
          </button>

          {isRolledBack ? (
            <span
              className="inline-flex items-center gap-1 rounded-menu bg-well px-1.5 py-0.5 text-mini text-secondary"
              data-turn-footer-status="rolled-back"
            >
              <Check className="size-3" aria-hidden="true" />
              Rolled back
            </span>
          ) : canRollback ? (
            confirmingRollback ? (
              <span
                className="inline-flex items-center gap-1 rounded-menu bg-well px-1.5 py-0.5"
                data-turn-footer-rollback-confirm="true"
              >
                <span className="text-secondary">Restore pre-turn files?</span>
                <button
                  type="button"
                  disabled={rollingBack}
                  data-turn-footer-action="confirm-rollback"
                  onClick={() => void handleConfirmRollback()}
                  className="rounded-sm bg-status-red-surface px-1.5 py-0.5 text-mini font-medium text-status-red transition-colors hover:opacity-90 disabled:opacity-50"
                >
                  {rollingBack ? "Rolling back…" : "Confirm"}
                </button>
                <button
                  type="button"
                  disabled={rollingBack}
                  data-turn-footer-action="cancel-rollback"
                  onClick={() => setConfirmingRollback(false)}
                  className="rounded-sm px-1.5 py-0.5 text-mini text-secondary hover:text-primary"
                >
                  Cancel
                </button>
              </span>
            ) : (
              <button
                type="button"
                data-turn-footer-action="rollback"
                onClick={() => {
                  setBlocked(null);
                  setRollbackError(null);
                  setConfirmingRollback(true);
                }}
                className="inline-flex items-center gap-1 rounded-menu px-1.5 py-0.5 text-mini text-secondary transition-colors hover:bg-well hover:text-primary focus-visible:bg-list-selection focus-visible:outline-none"
                title="Restore working tree files to the checkpoint before this turn"
              >
                <RotateCcw className="size-3" aria-hidden="true" />
                <span>Rollback</span>
              </button>
            )
          ) : null}
        </div>
      </div>

      {blocked ? (
        <div
          role="status"
          data-turn-footer-rollback-blocked="true"
          className="flex flex-wrap items-center gap-2 rounded-control bg-status-warning-surface px-2.5 py-1.5 text-small text-status-warning"
        >
          <span className="min-w-0 flex-1">{blocked.message}</span>
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              data-turn-footer-action="blocked-view-diff"
              onClick={openTurnDiff}
              className="inline-flex items-center gap-1 rounded-menu bg-popover px-2 py-0.5 text-mini font-medium text-primary shadow-control hover:opacity-90"
            >
              <GitCompareArrows className="size-3" aria-hidden="true" />
              View turn diff
            </button>
            {canCopyReversePatch ? (
              <button
                type="button"
                data-turn-footer-action="copy-reverse-patch"
                onClick={() => void handleCopyReversePatch()}
                className="inline-flex items-center gap-1 rounded-menu bg-popover px-2 py-0.5 text-mini font-medium text-primary shadow-control hover:opacity-90"
              >
                {copiedPatch ? (
                  <>
                    <Check className="size-3" aria-hidden="true" />
                    Copied patch
                  </>
                ) : (
                  <>
                    <Copy className="size-3" aria-hidden="true" />
                    Copy reverse patch
                  </>
                )}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}

      {rollbackError ? (
        <div
          role="alert"
          data-turn-footer-rollback-error="true"
          className="rounded-control bg-status-red-surface px-2.5 py-1.5 text-small text-status-red"
        >
          {rollbackError}
        </div>
      ) : null}
    </div>
  );
}
