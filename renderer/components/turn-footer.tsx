// Quiet, content-free facts about one settled assistant turn: how long it took,
// which model answered, provider-reported token totals when known, and compact
// per-turn Git checkpoint diff / rollback actions when available.

import * as React from "react";
import { Check, Copy, GitCompareArrows, RotateCcw } from "lucide-react";
import type { TurnFooterItem } from "../shared/assistant-turn-stats";
import type {
  CheckpointRestoreSafetyResult,
  GitTurnRollbackResult,
  TurnCheckpointSummaryV1,
} from "../shared/turn-checkpoints";

export interface TurnFooterProps {
  items: readonly TurnFooterItem[];
  checkpoint?: TurnCheckpointSummaryV1;
  onOpenTurnDiff?: (turnId: string) => void;
  onRollbackTurn?: (turnId: string) => Promise<GitTurnRollbackResult | void>;
  onCopyReversePatch?: (turnId: string) => Promise<boolean>;
}

export function TurnFooter({
  items,
  checkpoint,
  onOpenTurnDiff,
  onRollbackTurn,
  onCopyReversePatch,
}: TurnFooterProps) {
  const [confirmingRollback, setConfirmingRollback] = React.useState(false);
  const [rollingBack, setRollingBack] = React.useState(false);
  const [rolledBackLocally, setRolledBackLocally] = React.useState(false);
  const [blocked, setBlocked] = React.useState<CheckpointRestoreSafetyResult | null>(null);
  const [rollbackError, setRollbackError] = React.useState<string | null>(null);
  const [copiedPatch, setCopiedPatch] = React.useState(false);

  const hasCheckpointActions = Boolean(checkpoint && checkpoint.hasChanges && onOpenTurnDiff);
  if (items.length === 0 && !hasCheckpointActions) return null;

  const description = items.map((item) => item.description).join(", ");
  const isRolledBack = Boolean(checkpoint?.rolledBackAt) || rolledBackLocally;

  const handleConfirmRollback = async () => {
    if (!checkpoint || !onRollbackTurn || rollingBack) return;
    setRollingBack(true);
    setBlocked(null);
    setRollbackError(null);
    try {
      const result = await onRollbackTurn(checkpoint.turnId);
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
    if (!checkpoint || !onCopyReversePatch) return;
    const ok = await onCopyReversePatch(checkpoint.turnId);
    if (ok) {
      setCopiedPatch(true);
      setTimeout(() => setCopiedPatch(false), 2_000);
    }
  };

  return (
    <div className="flex min-w-0 flex-col gap-1.5" data-turn-footer-container="true">
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        {items.length > 0 ? (
          <p
            className="turn-footer flex min-w-0 items-center gap-1.5 text-mini text-tertiary tabular-nums"
            data-turn-footer="true"
            title={description}
          >
            <span className="sr-only">{`Response details: ${description}.`}</span>
            {items.map((item, index) => (
              <span
                key={item.kind}
                aria-hidden="true"
                data-turn-footer-item={item.kind}
                className={
                  item.kind === "model"
                    ? "flex min-w-0 items-center gap-1.5"
                    : "flex shrink-0 items-center gap-1.5"
                }
              >
                {index > 0 ? <span>·</span> : null}
                <span className={item.kind === "model" ? "min-w-0 truncate" : undefined}>
                  {item.text}
                </span>
              </span>
            ))}
          </p>
        ) : null}

        {hasCheckpointActions && checkpoint ? (
          <div
            className="flex shrink-0 items-center gap-1.5 text-mini text-tertiary tabular-nums"
            data-turn-checkpoint-actions="true"
          >
            {items.length > 0 ? <span aria-hidden="true">·</span> : null}
            <button
              type="button"
              data-turn-footer-action="diff"
              onClick={() => onOpenTurnDiff?.(checkpoint.turnId)}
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
            ) : onRollbackTurn ? (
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
        ) : null}
      </div>

      {blocked && checkpoint ? (
        <div
          role="status"
          data-turn-footer-rollback-blocked="true"
          className="flex flex-wrap items-center gap-2 rounded-control bg-status-warning-surface px-2.5 py-1.5 text-small text-status-warning"
        >
          <span className="min-w-0 flex-1">{blocked.message}</span>
          <div className="flex shrink-0 items-center gap-1.5">
            {onOpenTurnDiff ? (
              <button
                type="button"
                data-turn-footer-action="blocked-view-diff"
                onClick={() => onOpenTurnDiff(checkpoint.turnId)}
                className="inline-flex items-center gap-1 rounded-menu bg-popover px-2 py-0.5 text-mini font-medium text-primary shadow-control hover:opacity-90"
              >
                <GitCompareArrows className="size-3" aria-hidden="true" />
                View turn diff
              </button>
            ) : null}
            {onCopyReversePatch ? (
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
