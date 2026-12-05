// Soft semantic Ready for Dev badge (H7) rendered in frame headers and the
// side panel's Handoff section. Uses soft semantic fills with no decorative
// borders (docs/design-guide.md).

import { AlertCircle, CheckCircle2 } from "lucide-react";
import {
  readyForDevStaleSummary,
  readyForDevStatus,
} from "../../shared/design-canvas/ready-for-dev";
import type { DesignFrame } from "../../shared/design-canvas/schema";

export function ReadyForDevBadge({
  frame,
  lastSavedAtMs,
  openComments = 0,
  verbose = false,
}: {
  frame: DesignFrame;
  lastSavedAtMs?: number | null;
  openComments?: number;
  /** Full wording ("Ready for dev" / "Needs re-review") for the side panel; compact in frame headers. */
  verbose?: boolean;
}) {
  const status = readyForDevStatus(frame, { lastSavedAtMs, openComments });
  if (status.state === "none") return null;
  const who = status.markedBy === "aiden" ? "Aiden" : "you";
  const staleDetail =
    status.state === "stale" ? readyForDevStaleSummary(status.reasons, openComments) : "";
  const title =
    status.state === "stale"
      ? `Needs re-review${staleDetail ? ` (${staleDetail})` : ""} · marked ready by ${who}`
      : `Ready for dev · marked by ${who}`;
  const label =
    status.state === "stale"
      ? verbose
        ? "Needs re-review"
        : "Needs review"
      : verbose
        ? "Ready for dev"
        : "Ready";
  return (
    <span
      data-ready-for-dev-state={status.state}
      title={title}
      className={`inline-flex shrink-0 items-center gap-1 rounded-full px-2 py-0.5 text-small font-medium ${
        status.state === "stale"
          ? "bg-status-warning-surface text-status-warning"
          : "bg-status-green-surface text-status-green"
      }`}
    >
      {status.state === "stale" ? (
        <AlertCircle aria-hidden className="size-3 shrink-0" />
      ) : (
        <CheckCircle2 aria-hidden className="size-3 shrink-0" />
      )}
      <span>{label}</span>
    </span>
  );
}
