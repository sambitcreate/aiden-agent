import { Badge, Text } from "../components/ui";
import type { AttemptSnapshot } from "../shared/images/run-types";
import { attemptDetail, attemptStatus, summarizeNodeAttempts } from "./run-view-core";

export function AttemptBadge({
  attempt,
  attempts,
}: {
  attempt?: AttemptSnapshot;
  attempts?: readonly AttemptSnapshot[];
}) {
  const summary =
    attempts && attempts.length > 0
      ? summarizeNodeAttempts(attempts)
      : attempt
        ? { status: attemptStatus(attempt), detail: attemptDetail(attempt) }
        : null;
  if (!summary) return null;
  return (
    // Not a live region: the run panel's headline is the one place run progress is announced.
    <div className="flex min-w-0 flex-col items-start gap-1">
      <Badge color={summary.status.tone}>{summary.status.label}</Badge>
      {summary.detail ? <Text variant="small" color="secondary">{summary.detail}</Text> : null}
    </div>
  );
}
