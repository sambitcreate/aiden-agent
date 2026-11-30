import { LiveGuard } from "../components/live-guard";
import { Button, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Text } from "../components/ui";
import type { RunSnapshot, RunSummary } from "../shared/images/run-types";
import { AttemptBadge } from "./attempt-badge";
import { relativeTime, runStateLabel } from "./gallery-core";
import { RETRY_OPTIONS, costLabel, runHeadline, type RetryScopeKind } from "./run-view-core";

const RETRYABLE = new Set(["failed", "cancelled", "interrupted"]);
const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });

function runOptionLabel(run: RunSummary, now: number, isLatest: boolean): string {
  const when = relativeTime(run.createdAt, now, (timestamp) => dateFormat.format(timestamp));
  const prefix = isLatest ? "Latest" : when;
  return `${prefix} · ${runStateLabel(run.state)}`;
}

export function RunPanel({
  snapshot,
  runs,
  selectedRunId,
  onSelectRun,
  nodeTitles,
  busy = false,
  stopping = false,
  skipUnchanged = false,
  onSkipUnchangedChange,
  now = Date.now(),
  onStop,
  onRetry,
}: {
  snapshot: RunSnapshot | null;
  /** Recent runs for this workflow; when more than one exists, a switcher lets the user inspect earlier runs. */
  runs?: readonly RunSummary[];
  selectedRunId?: string | null;
  onSelectRun?(runId: string): void;
  /** A run is being prepared or started; retrying again now is blocked until it settles. */
  busy?: boolean;
  /** A Stop request is already in flight. */
  stopping?: boolean;
  /** Skip unchanged Generate Image nodes whose cached outputs match their current inputs. */
  skipUnchanged?: boolean;
  onSkipUnchangedChange?(next: boolean): void;
  now?: number;
  nodeTitles: ReadonlyMap<string, string>;
  onStop(): void;
  onRetry(nodeId: string, kind: RetryScopeKind): void;
}) {
  if (!snapshot) return null;
  const running = snapshot.run.state === "running";
  const requests = snapshot.attempts.filter((attempt) => attempt.provider !== undefined);
  const showRunPicker = Boolean(runs && runs.length > 1 && onSelectRun);
  const activeRunId = selectedRunId ?? snapshot.run.runId;
  return (
    <section aria-label="Run" className="flex flex-col gap-3 p-3">
      {onSkipUnchangedChange ? (
        <label className="flex items-center justify-between gap-2 rounded-control bg-well px-2.5 py-1.5">
          <Text variant="small" color="secondary">Skip unchanged</Text>
          <Switch
            checked={skipUnchanged}
            onCheckedChange={onSkipUnchangedChange}
            disabled={running}
            aria-label="Skip unchanged"
          />
        </label>
      ) : null}
      {showRunPicker && runs && onSelectRun ? (
        <Select value={activeRunId} onValueChange={onSelectRun}>
          <SelectTrigger aria-label="Select run" size="small">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {runs.map((entry, index) => (
              <SelectItem key={entry.runId} value={entry.runId}>
                {runOptionLabel(entry, now, index === 0)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
      <header className="flex items-center gap-2">
        <Text variant="strong" className="min-w-0 flex-1" role="status">
          {runHeadline(snapshot.run)}
        </Text>
        {running ? (
          <Button size="small" variant="muted" disabled={stopping} onClick={onStop}>
            {stopping ? "Stopping…" : "Stop"}
          </Button>
        ) : null}
      </header>
      <ul className="flex flex-col gap-3" aria-label="Image requests in this run">
        {requests.map((attempt) => {
          const cost = costLabel(attempt);
          return (
            <li key={`${attempt.nodeId}:${attempt.variant}`} className="flex flex-col gap-1">
              <Text truncate>{nodeTitles.get(attempt.nodeId) ?? "Generate Image"}</Text>
              <AttemptBadge attempt={attempt} />
              {cost ? <Text variant="small" color="secondary">{cost}</Text> : null}
              {!running && RETRYABLE.has(attempt.state) ? (
                <LiveGuard guard="you">
                  <div className="flex flex-wrap gap-1">
                    {RETRY_OPTIONS.map((option) => (
                      <Button key={option.kind} size="small" variant="transparent" title={option.hint} disabled={busy} onClick={() => onRetry(attempt.nodeId, option.kind)}>
                        {option.label}
                      </Button>
                    ))}
                  </div>
                </LiveGuard>
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
