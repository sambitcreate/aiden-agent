// Quiet, content-free facts about one settled assistant turn: how long it took,
// which model answered, provider-reported token totals when known, and compact
// per-turn Git checkpoint diff / rollback actions when available.

import * as React from "react";
import type { TurnFooterItem } from "../shared/assistant-turn-stats";
import type { GitTurnRollbackResult, TurnCheckpointSummaryV1 } from "../shared/turn-checkpoints";

const LazyTurnFooterCheckpointActions = React.lazy(
  () => import("./turn-footer-checkpoint-actions"),
);

export interface TurnFooterProps {
  items: readonly TurnFooterItem[];
  checkpoint?: TurnCheckpointSummaryV1;
  workspaceId?: string;
  chatId?: string;
  onOpenTurnDiff?: (turnId: string) => void;
  onRollbackTurn?: (turnId: string) => Promise<GitTurnRollbackResult | void>;
  onCopyReversePatch?: (turnId: string) => Promise<boolean>;
}

export function TurnFooter({
  items,
  checkpoint,
  workspaceId,
  chatId,
  onOpenTurnDiff,
  onRollbackTurn,
  onCopyReversePatch,
}: TurnFooterProps) {
  const hasCheckpointActions = Boolean(checkpoint && checkpoint.hasChanges && onOpenTurnDiff);
  if (items.length === 0 && !hasCheckpointActions) return null;

  const description = items.map((item) => item.description).join(", ");
  const itemsNode =
    items.length > 0 ? (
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
    ) : null;

  if (hasCheckpointActions && checkpoint && onOpenTurnDiff) {
    return (
      <React.Suspense fallback={itemsNode}>
        <LazyTurnFooterCheckpointActions
          hasItems={items.length > 0}
          itemsNode={itemsNode}
          checkpoint={checkpoint}
          workspaceId={workspaceId}
          chatId={chatId}
          onOpenTurnDiff={onOpenTurnDiff}
          onRollbackTurn={onRollbackTurn}
          onCopyReversePatch={onCopyReversePatch}
        />
      </React.Suspense>
    );
  }

  return itemsNode;
}
