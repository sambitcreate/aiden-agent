// Live account of what the agent is doing. While a turn runs the feed is a
// three-row ticker with stable row identities and quiet, opacity-only arrivals. When the turn settles it collapses to one deterministic
// summary of the work, expandable to the full trail.

import * as React from "react";
import { ChevronRight, CircleAlert } from "lucide-react";
import { Text } from "./ui-core";
import { useStickySectionCollapse } from "../lib/sticky-section";
import {
  activityIssueCount,
  activityLine,
  activityLineText,
  isCompactContextOnly,
  isStoppedByUser,
  summarizeActivity,
  type ActivityLine,
} from "../lib/agent-steps";
import { isToolStep, type AgentStep, type GenerationTimeline } from "../shared/generation-timeline";
import {
  applyCommandOutputFrame,
  applyCommandOutputSnapshot,
  initialCommandOutputViewState,
  isValidCommandToolCallId,
  parseCommandOutputFrame,
  type CommandOutputViewState,
} from "../shared/command-output";
import { onNotification } from "../lib/ipc-bridge";
import { subscribeCommandOutput, unsubscribeCommandOutput } from "../lib/ipc";
import type { WorkDetailsMode } from "../shared/appearance";
import { workDetailsOpen } from "../lib/work-details";
import {
  getLiveToolOutput,
  subscribeLiveToolOutput,
  type LiveToolOutputSnapshot,
} from "../lib/chat-terminal-sync";
import { DisclosureCollapseBoundary } from "./disclosure-collapse-boundary";
import { pauseWhenUnseen } from "../lib/offscreen-pause";
import { usePresence } from "../lib/use-presence";

/** Rows kept in the collapsed ticker. The topmost sits under the fade mask. */
const TICKER_ROWS = 3;

function toneClass(tone: ActivityLine["tone"]): string {
  if (tone === "error") return "text-status-red";
  if (tone === "warning") return "text-support-warning";
  return "text-secondary";
}

function compactLineCount(value: number): string {
  if (value < 1_000) return String(value);
  if (value < 1_000_000) {
    const thousands = value / 1_000;
    return `${thousands < 10 ? thousands.toFixed(1).replace(/\.0$/u, "") : Math.round(thousands)}k`;
  }
  const millions = value / 1_000_000;
  return `${millions < 10 ? millions.toFixed(1).replace(/\.0$/u, "") : Math.round(millions)}m`;
}

function LineChanges({ additions, deletions }: { additions: number; deletions: number }) {
  if (additions === 0 && deletions === 0) return null;
  return (
    <span
      className="ml-1 inline-flex whitespace-nowrap font-mono text-[0.9em] font-medium tabular-nums"
      role="group"
      aria-label={`${additions} additions, ${deletions} deletions`}
    >
      <span className="text-support-green">+{compactLineCount(additions)}</span>
      <span className="ml-1 text-support-red">−{compactLineCount(deletions)}</span>
    </span>
  );
}

function StepLine({ step, stopped }: { step: AgentStep; stopped: boolean }) {
  const line = activityLine(step, { stoppedByUser: stopped });
  return (
    <>
      <span className={`${toneClass(line.tone)} font-medium`}>{line.verb}</span>
      {line.object ? <span className="font-normal text-tertiary"> {line.object}</span> : null}
      {isToolStep(step) && step.lineChanges ? <LineChanges {...step.lineChanges} /> : null}
      {isToolStep(step) && step.producedFile ? (
        <span
          className="ml-2 rounded-control bg-list-hover px-2 py-0.5 text-mini text-secondary"
          title={step.producedFile.relativePath}
        >
          File {step.producedFile.operation} · {step.producedFile.relativePath.split("/").pop()}
        </span>
      ) : null}
    </>
  );
}

// Rows are memoized by step: the live timeline keeps an unchanged step's
// object between updates, so only the step that changed renders again.

/** A single fixed-height ticker row. Height must stay in step with the CSS shift. */
const TickerRow = React.memo(function TickerRow({
  step,
  stopped,
}: {
  step: AgentStep;
  stopped: boolean;
}) {
  // A pending tool step is the model still writing the call's arguments, so
  // it shimmers like any other work in progress. Approval waits do not.
  const active = !isToolStep(step)
    ? step.finishedAt === undefined
    : step.status === "pending" || step.status === "running";
  return (
    <div
      className="activity-feed-row flex h-6 min-w-0 items-center"
      data-activity-stage={activityLine(step).stage}
    >
      <span
        ref={active ? pauseWhenUnseen : undefined}
        className={`activity-feed-detail-label min-w-0 truncate text-mini text-secondary ${
          active ? "agent-thinking-shimmer" : ""
        }`}
      >
        <StepLine step={step} stopped={stopped} />
      </span>
    </div>
  );
});

/** Distance from the bottom (in px) still considered pinned for auto-scroll. */
const LIVE_OUTPUT_BOTTOM_THRESHOLD_PX = 8;

function useLiveToolOutput(
  streamId: string | undefined,
  toolCallId: string | undefined,
): LiveToolOutputSnapshot | null {
  return React.useSyncExternalStore(
    subscribeLiveToolOutput,
    () => getLiveToolOutput(streamId, toolCallId),
    () => getLiveToolOutput(streamId, toolCallId),
  );
}

function isRunningCommandStep(step: AgentStep): step is Extract<AgentStep, { kind: "tool" }> {
  return isToolStep(step) && step.toolName === "run_command" && step.status === "running";
}

function LiveCommandOutputWell({
  output,
  expanded,
  onToggleExpanded,
  showCollapseToggle = false,
}: {
  output: LiveToolOutputSnapshot;
  expanded: boolean;
  onToggleExpanded?: () => void;
  showCollapseToggle?: boolean;
}) {
  const [autoScroll, setAutoScroll] = React.useState(true);
  const scrollRef = React.useRef<HTMLDivElement | null>(null);

  React.useEffect(() => {
    if (!expanded || !autoScroll) return;
    const node = scrollRef.current;
    if (!node) return;
    node.scrollTop = node.scrollHeight;
  }, [output.text, expanded, autoScroll]);

  const handleScroll = React.useCallback(() => {
    const node = scrollRef.current;
    if (!node) return;
    const atBottom =
      node.scrollHeight - node.scrollTop - node.clientHeight <= LIVE_OUTPUT_BOTTOM_THRESHOLD_PX;
    if (!atBottom && autoScroll) {
      setAutoScroll(false);
    }
  }, [autoScroll]);

  const handleToggleAutoScroll = React.useCallback(() => {
    setAutoScroll((prev) => {
      const next = !prev;
      if (next && scrollRef.current) {
        scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
      }
      return next;
    });
  }, []);

  if (!expanded) {
    if (!showCollapseToggle || !onToggleExpanded) return null;
    return (
      <div className="mt-1 flex justify-end">
        <button
          type="button"
          onClick={onToggleExpanded}
          className="rounded-xs text-mini font-medium text-tertiary transition-colors hover:text-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
          data-live-output-toggle="true"
        >
          Show output
        </button>
      </div>
    );
  }

  return (
    <div
      className="mt-1.5 overflow-hidden rounded-card border border-separator bg-well"
      data-live-output-well="true"
    >
      <div className="flex items-center justify-between gap-2 border-b border-separator bg-well px-3 py-1.5">
        <span className="min-w-0 truncate text-mini text-tertiary">
          {output.truncated ? "Earlier output omitted" : ""}
        </span>
        <div className="flex shrink-0 items-center gap-3">
          <button
            type="button"
            onClick={handleToggleAutoScroll}
            className="rounded-xs text-mini font-medium text-secondary transition-colors hover:text-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
            data-live-output-scroll-toggle="true"
          >
            {autoScroll ? "Pause scroll" : "Auto-scroll"}
          </button>
          {showCollapseToggle && onToggleExpanded ? (
            <button
              type="button"
              onClick={onToggleExpanded}
              className="rounded-xs text-mini font-medium text-secondary transition-colors hover:text-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
              data-live-output-toggle="true"
            >
              Hide output
            </button>
          ) : null}
        </div>
      </div>
      <div
        ref={scrollRef}
        onScroll={handleScroll}
        className="max-h-56 overflow-y-auto px-3 py-2 font-mono text-small leading-relaxed text-primary"
        data-live-output-scroll="true"
      >
        <pre className="m-0 whitespace-pre-wrap break-words font-mono text-small">
          {output.text}
        </pre>
      </div>
    </div>
  );
}

const TickerLiveCommandOutput = React.memo(function TickerLiveCommandOutput({
  generationId,
  toolCallId,
}: {
  generationId: string;
  toolCallId: string;
}) {
  const output = useLiveToolOutput(generationId, toolCallId);
  const [expanded, setExpanded] = React.useState(true);
  if (!output?.text) return null;
  return (
    <LiveCommandOutputWell
      output={output}
      expanded={expanded}
      onToggleExpanded={() => setExpanded((prev) => !prev)}
      showCollapseToggle
    />
  );
});

let nextCommandOutputSubscriptionSeq = 0;

function createCommandOutputSubscriptionId(): string {
  nextCommandOutputSubscriptionSeq += 1;
  return `cmd-sub-${nextCommandOutputSubscriptionSeq}`;
}

function emptyCommandOutputLabel(output: CommandOutputViewState): string {
  if (!output.loaded) return "Loading output…";
  if (output.status === "evicted") return "Command output is no longer buffered.";
  if (output.status === "unavailable") return "Output is no longer available.";
  if (output.status === "finished") return "Command finished with no output.";
  return "No output yet.";
}

const CommandOutputPanel = React.memo(function CommandOutputPanel({
  streamId,
  toolCallId,
}: {
  streamId: string;
  toolCallId: string;
}) {
  const [output, setOutput] = React.useState<CommandOutputViewState>(initialCommandOutputViewState);

  React.useEffect(() => {
    let active = true;
    const subscriptionId = createCommandOutputSubscriptionId();
    setOutput(initialCommandOutputViewState());
    const unsub = onNotification<unknown>("chat:command-output", (payload) => {
      if (!active) return;
      const frame = parseCommandOutputFrame(payload);
      if (!frame || frame.streamId !== streamId || frame.toolCallId !== toolCallId) return;
      if (frame.subscriptionId !== undefined && frame.subscriptionId !== subscriptionId) return;
      setOutput((prev) => applyCommandOutputFrame(prev, frame));
    });

    void subscribeCommandOutput(streamId, toolCallId, subscriptionId)
      .then((snapshot) => {
        if (!active) return;
        if (snapshot) {
          setOutput((prev) => applyCommandOutputSnapshot(prev, snapshot));
        } else {
          setOutput((prev) =>
            prev.loaded ? prev : { ...prev, status: "unavailable", finished: true, loaded: true },
          );
        }
      })
      .catch(() => {
        if (active) {
          setOutput((prev) =>
            prev.loaded ? prev : { ...prev, status: "unavailable", finished: true, loaded: true },
          );
        }
      });

    return () => {
      active = false;
      unsub();
      void unsubscribeCommandOutput(streamId, toolCallId, subscriptionId).catch(() => undefined);
    };
  }, [streamId, toolCallId]);

  return (
    <div className="mt-1 mb-1.5 min-w-0 rounded-control bg-list-hover px-2.5 py-1.5">
      {output.truncated ? (
        <div className="mb-1 text-mini text-tertiary">Showing latest output (truncated)</div>
      ) : null}
      {output.status === "evicted" ? (
        <div className="mb-1 text-mini text-tertiary">Live output buffer was evicted.</div>
      ) : null}
      <pre
        data-testid="command-output-text"
        data-command-output-status={output.status}
        data-command-output-finished={output.finished ? "true" : "false"}
        className="max-h-48 overflow-auto whitespace-pre-wrap break-words font-mono text-mini text-secondary"
      >
        {output.text || emptyCommandOutputLabel(output)}
      </pre>
    </div>
  );
});

const TrailRow = React.memo(function TrailRow({
  generationId,
  step,
  stopped,
  showLiveOutput,
}: {
  generationId: string;
  step: AgentStep;
  stopped: boolean;
  showLiveOutput: boolean;
}) {
  const [commandOutputExpanded, setCommandOutputExpanded] = React.useState(false);
  const canInspectOutput = Boolean(
    generationId &&
    isToolStep(step) &&
    step.toolName === "run_command" &&
    isValidCommandToolCallId(step.toolCallId),
  );
  const activeCommand = showLiveOutput && isRunningCommandStep(step);
  const output = useLiveToolOutput(
    activeCommand ? generationId : undefined,
    activeCommand ? step.toolCallId : undefined,
  );
  const [liveOutputExpanded, setLiveOutputExpanded] = React.useState(true);
  const hasLiveOutput = Boolean(activeCommand && output?.text);
  return (
    <div
      className="flex min-h-5 min-w-0 flex-col py-px"
      role="listitem"
      data-activity-stage={activityLine(step).stage}
    >
      <div className="flex min-w-0 items-start justify-between gap-2">
        <div className="flex min-w-0 items-start gap-1">
          {canInspectOutput ? (
            <button
              type="button"
              aria-expanded={commandOutputExpanded}
              aria-label={commandOutputExpanded ? "Hide command output" : "Show command output"}
              onClick={() => setCommandOutputExpanded((prev) => !prev)}
              className="mt-0.5 inline-flex shrink-0 items-center justify-center rounded-control p-0.5 text-tertiary transition-colors hover:bg-list-hover hover:text-secondary focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1"
            >
              <ChevronRight
                className={`size-3 transition-transform ${commandOutputExpanded ? "rotate-90" : ""}`}
                aria-hidden="true"
              />
            </button>
          ) : null}
          <span className="activity-feed-detail-label min-w-0 break-words text-mini text-secondary">
            <StepLine step={step} stopped={stopped} />
          </span>
        </div>
        {hasLiveOutput ? (
          <button
            type="button"
            onClick={() => setLiveOutputExpanded((prev) => !prev)}
            className="shrink-0 rounded-xs text-mini font-medium text-tertiary transition-colors hover:text-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
            data-live-output-toggle="true"
          >
            {liveOutputExpanded ? "Hide output" : "Show output"}
          </button>
        ) : null}
      </div>
      {canInspectOutput && commandOutputExpanded && generationId && isToolStep(step) ? (
        <CommandOutputPanel streamId={generationId} toolCallId={step.toolCallId} />
      ) : null}
      {hasLiveOutput && output ? (
        <LiveCommandOutputWell output={output} expanded={liveOutputExpanded} />
      ) : null}
    </div>
  );
});

interface ActivityFeedProps {
  timeline: GenerationTimeline | null;
  animate?: boolean;
  mode?: WorkDetailsMode;
  retainDetails?: boolean;
}

function areTimelinesEquivalent(
  a: GenerationTimeline | null,
  b: GenerationTimeline | null,
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  if (
    a.generationId !== b.generationId ||
    a.status !== b.status ||
    a.startedAt !== b.startedAt ||
    a.finishedAt !== b.finishedAt ||
    a.claimCheck !== b.claimCheck ||
    a.steps.length !== b.steps.length
  ) {
    return false;
  }
  for (let index = 0; index < a.steps.length; index += 1) {
    if (a.steps[index] !== b.steps[index]) return false;
  }
  return true;
}

export const ActivityFeed = React.memo(
  function ActivityFeed({
    timeline,
    animate = true,
    mode = "standard",
    retainDetails = false,
  }: ActivityFeedProps) {
    // The last timeline stays on screen while the feed animates out.
    const lastTimelineRef = React.useRef(timeline);
    if (timeline) lastTimelineRef.current = timeline;
    const rootRef = React.useRef<HTMLElement | null>(null);
    const { rendered, exiting } = usePresence(timeline !== null, rootRef);
    const setRoot = React.useCallback((node: HTMLElement | null) => {
      rootRef.current = node;
    }, []);
    const visible = rendered ? (timeline ?? lastTimelineRef.current) : null;
    const [choice, setChoice] = React.useState<boolean | null>(null);
    const attention =
      Boolean(visible?.claimCheck) || (visible ? activityIssueCount(visible) > 0 : false);
    const eligible = visible?.status === "running" || retainDetails;
    const open = choice ?? (attention || workDetailsOpen(mode, eligible));
    const autoOpenKeyRef = React.useRef<string | null>(null);
    const {
      sectionRef,
      headerRef,
      noteCollapse,
      noteAutomaticCollapse,
      restoreAfterCollapse,
      onFocusCapture,
    } = useStickySectionCollapse<HTMLDetailsElement, HTMLElement>();
    const setSection = React.useCallback(
      (node: HTMLDetailsElement | null) => {
        sectionRef.current = node;
        rootRef.current = node;
      },
      [sectionRef],
    );

    React.useEffect(() => {
      if (!timeline) return;
      // The ticker already narrates a healthy run, so only an outcome the user
      // has to act on forces the full trail open.
      const attention = Boolean(timeline.claimCheck) || activityIssueCount(timeline) > 0;
      const autoOpenKey = `${timeline.generationId}:${timeline.claimCheck ? "claim" : "issue"}`;
      if (attention && autoOpenKeyRef.current !== autoOpenKey) {
        autoOpenKeyRef.current = autoOpenKey;
        setChoice(null);
      }
    }, [timeline]);

    if (!visible?.steps.length) return null;
    const running = visible.status === "running";
    const issues = activityIssueCount(visible);
    const compactOnly = isCompactContextOnly(visible.steps);
    // A healthy lone compaction is fully told by its own line in the header, so a
    // trail would only repeat it. A claim check still needs the disclosure body.
    const stepInHeader = compactOnly && issues === 0;
    const disclosure = !stepInHeader || Boolean(visible.claimCheck);
    const showTicker = mode === "standard" && (running || retainDetails) && (!open || !disclosure);
    const rows = visible.steps.slice(-TICKER_ROWS);
    const newest = visible.steps[visible.steps.length - 1];
    const activeRunningCommand = running
      ? [...visible.steps].reverse().find(isRunningCommandStep)
      : undefined;
    const presence = exiting ? "exiting" : "visible";
    const header = (
      <>
        {showTicker && newest ? (
          <div
            className="activity-feed-window min-w-0 flex-1 overflow-hidden"
            data-masked={rows.length === TICKER_ROWS ? "true" : "false"}
            role={running ? "status" : undefined}
            aria-live={running ? "polite" : undefined}
            aria-label={activityLineText(newest, {
              stoppedByUser: isStoppedByUser(visible, newest),
            })}
          >
            <div className="activity-feed-stack flex flex-col">
              {rows.map((step) => (
                <TickerRow key={step.id} step={step} stopped={isStoppedByUser(visible, step)} />
              ))}
            </div>
          </div>
        ) : (
          <Text
            variant="small-strong"
            color="secondary"
            ref={running ? pauseWhenUnseen : undefined}
            className={`activity-feed-summary-label min-w-0 flex-1 truncate ${
              running ? "agent-thinking-shimmer" : ""
            }`}
          >
            {stepInHeader && newest ? (
              <StepLine step={newest} stopped={isStoppedByUser(visible, newest)} />
            ) : (
              summarizeActivity(visible)
            )}
          </Text>
        )}
        {issues ? (
          <Text variant="small-strong" className="shrink-0 text-support-warning">
            {issues === 1 ? "1 issue" : `${issues} issues`}
          </Text>
        ) : null}
      </>
    );

    if (!disclosure) {
      return (
        <div
          ref={setRoot}
          className="activity-feed min-w-0"
          data-presence={presence}
          data-animate={animate ? "true" : "false"}
          data-state="closed"
        >
          <div
            className={`-mx-1.5 flex min-w-0 gap-2 rounded-control px-1.5 py-0.5 ${
              showTicker ? "items-end" : "items-center"
            }`}
          >
            {header}
          </div>
        </div>
      );
    }

    return (
      <>
        <DisclosureCollapseBoundary
          expanded={open}
          beforeCollapse={noteAutomaticCollapse}
          afterCollapse={restoreAfterCollapse}
        >
          <details
            ref={setSection}
            onFocusCapture={onFocusCapture}
            className="transcript-sticky-section activity-feed group/activity min-w-0"
            data-presence={presence}
            data-animate={animate ? "true" : "false"}
            data-state={open ? "open" : "closed"}
            open={open}
          >
            <summary
              ref={headerRef}
              onClick={(event) => {
                event.preventDefault();
                if (open) noteCollapse();
                setChoice(!open);
              }}
              className={`transcript-sticky-header -mx-1.5 flex min-w-0 list-none gap-2 rounded-control px-1.5 py-0.5 outline-none transition-colors ${
                showTicker ? "items-end" : "items-center"
              }`}
            >
              {header}
              <ChevronRight
                className="agent-activity-chevron size-3.5 shrink-0 text-tertiary transition-transform group-open/activity:rotate-90"
                aria-hidden="true"
              />
            </summary>
            <div className="mt-0.5 flex flex-col">
              {stepInHeader ? null : (
                <div className="flex flex-col" role="list">
                  {visible.steps.map((step) => (
                    <TrailRow
                      key={step.id}
                      generationId={visible.generationId}
                      step={step}
                      stopped={isStoppedByUser(visible, step)}
                      showLiveOutput={open}
                    />
                  ))}
                </div>
              )}
              {visible.claimCheck ? (
                <div
                  className="mt-1.5 flex items-start gap-2 rounded-control bg-status-warning-surface px-2.5 py-2"
                  role={animate ? "alert" : "note"}
                >
                  <CircleAlert
                    className="mt-0.5 size-3.5 shrink-0 text-status-warning"
                    aria-hidden="true"
                  />
                  <span className="min-w-0">
                    <Text as="span" variant="small-strong" className="block text-status-warning">
                      Success not verified
                    </Text>
                    <Text as="span" variant="small" color="secondary" className="mt-0.5 block">
                      A required action or check did not complete. Review the issues above before
                      relying on this response.
                    </Text>
                  </span>
                </div>
              ) : null}
            </div>
          </details>
        </DisclosureCollapseBoundary>
        {!open && activeRunningCommand ? (
          <TickerLiveCommandOutput
            key={activeRunningCommand.toolCallId}
            generationId={visible.generationId}
            toolCallId={activeRunningCommand.toolCallId}
          />
        ) : null}
      </>
    );
  },
  (prev, next) =>
    areTimelinesEquivalent(prev.timeline, next.timeline) &&
    (prev.animate ?? true) === (next.animate ?? true) &&
    (prev.mode ?? "standard") === (next.mode ?? "standard") &&
    (prev.retainDetails ?? false) === (next.retainDetails ?? false),
);
