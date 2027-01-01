// Live account of what the agent is doing. While a turn runs the feed is a
// three-row ticker with stable row identities and quiet, opacity-only arrivals. When the turn settles it collapses to one deterministic
// summary of the work, expandable to the full trail.

import * as React from "react";
import { ChevronRight, CircleAlert, FileText, FolderOpen, MoreHorizontal } from "lucide-react";
import { Text } from "./ui-core";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "./ui-overlays";
import { useOptionalEnvironmentActions } from "./environment-panel";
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
import { DisclosureCollapseBoundary } from "./disclosure-collapse-boundary";
import { pauseWhenUnseen } from "../lib/offscreen-pause";
import { usePresence } from "../lib/use-presence";

/** Rows kept in the collapsed ticker. The topmost sits under the fade mask. */
const TICKER_ROWS = 3;
const IS_MAC = typeof navigator !== "undefined" && /Mac/u.test(navigator.userAgent);
const ACTIONABLE_FILE_TOOLS = new Set(["read_file", "write_file", "edit_file", "move_file"]);
const WINDOWS_ABSOLUTE_PATH = /^[a-zA-Z]:[\\/]/u;

function sanitizeWorkspaceRelativePath(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const cleaned = value.replace(/\\/gu, "/").trim();
  if (
    !cleaned ||
    cleaned.startsWith("/") ||
    cleaned.startsWith("~") ||
    WINDOWS_ABSOLUTE_PATH.test(cleaned)
  ) {
    return undefined;
  }
  for (let index = 0; index < cleaned.length; index += 1) {
    const code = cleaned.codePointAt(index) ?? 0;
    if (code <= 31 || code === 127) return undefined;
  }
  const segments = cleaned.split("/").filter((segment) => segment && segment !== ".");
  if (!segments.length || segments.some((segment) => segment === "..")) return undefined;
  return segments.join("/");
}

function actionableFileTarget(step: AgentStep, line: ActivityLine): string | undefined {
  if (!isToolStep(step) || step.status === "pending") return undefined;
  if (!ACTIONABLE_FILE_TOOLS.has(step.toolName)) return undefined;
  if (!step.target || line.object !== step.target) return undefined;
  return sanitizeWorkspaceRelativePath(step.target);
}

function actionableProducedFilePath(step: AgentStep): string | undefined {
  if (!isToolStep(step) || step.status === "pending") return undefined;
  if (!ACTIONABLE_FILE_TOOLS.has(step.toolName)) return undefined;
  return sanitizeWorkspaceRelativePath(step.producedFile?.relativePath);
}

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

function StepLine({
  step,
  stopped,
  onOpenFile,
}: {
  step: AgentStep;
  stopped: boolean;
  onOpenFile?: (path: string) => void;
}) {
  const line = activityLine(step, { stoppedByUser: stopped });
  const targetPath = onOpenFile ? actionableFileTarget(step, line) : undefined;
  const producedPath = onOpenFile ? actionableProducedFilePath(step) : undefined;
  return (
    <>
      <span className={`${toneClass(line.tone)} font-medium`}>{line.verb}</span>
      {line.object ? (
        targetPath && onOpenFile ? (
          <>
            {" "}
            <button
              type="button"
              onClick={() => onOpenFile(targetPath)}
              className="inline cursor-pointer rounded-control font-normal text-secondary underline-offset-2 transition-colors hover:text-primary hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1"
            >
              {line.object}
            </button>
          </>
        ) : (
          <span className="font-normal text-tertiary"> {line.object}</span>
        )
      ) : null}
      {isToolStep(step) && step.lineChanges ? <LineChanges {...step.lineChanges} /> : null}
      {isToolStep(step) && step.producedFile ? (
        producedPath && onOpenFile ? (
          <button
            type="button"
            onClick={() => onOpenFile(producedPath)}
            className="ml-2 inline-flex cursor-pointer items-center rounded-control bg-list-hover px-2 py-0.5 text-mini text-secondary transition-colors hover:bg-fill-tertiary hover:text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1"
            title={step.producedFile.relativePath}
          >
            File {step.producedFile.operation} · {step.producedFile.relativePath.split("/").pop()}
          </button>
        ) : (
          <span
            className="ml-2 rounded-control bg-list-hover px-2 py-0.5 text-mini text-secondary"
            title={step.producedFile.relativePath}
          >
            File {step.producedFile.operation} · {step.producedFile.relativePath.split("/").pop()}
          </span>
        )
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
  step,
  stopped,
  streamId,
  onOpenFile,
  onRevealFile,
}: {
  step: AgentStep;
  stopped: boolean;
  streamId?: string;
  onOpenFile?: (path: string) => void;
  onRevealFile?: (path: string) => void | Promise<void>;
}) {
  const [expanded, setExpanded] = React.useState(false);
  const canInspectOutput = Boolean(
    streamId &&
    isToolStep(step) &&
    step.toolName === "run_command" &&
    isValidCommandToolCallId(step.toolCallId),
  );
  const line = activityLine(step, { stoppedByUser: stopped });
  const actionPath = actionableProducedFilePath(step) ?? actionableFileTarget(step, line);
  const hasFileActions = Boolean(actionPath && (onOpenFile || onRevealFile));

  return (
    <div
      className={
        hasFileActions
          ? "group/trail-row -mx-1 flex min-h-5 min-w-0 flex-col rounded-control px-1 py-px transition-colors hover:bg-list-hover"
          : "flex min-h-5 min-w-0 flex-col py-px"
      }
      role="listitem"
      data-activity-stage={line.stage}
    >
      <div className="flex min-w-0 items-start gap-1">
        {canInspectOutput ? (
          <button
            type="button"
            aria-expanded={expanded}
            aria-label={expanded ? "Hide command output" : "Show command output"}
            onClick={() => setExpanded((prev) => !prev)}
            className="mt-0.5 inline-flex shrink-0 items-center justify-center rounded-control p-0.5 text-tertiary transition-colors hover:bg-list-hover hover:text-secondary focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1"
          >
            <ChevronRight
              className={`size-3 transition-transform ${expanded ? "rotate-90" : ""}`}
              aria-hidden="true"
            />
          </button>
        ) : null}
        <span className="activity-feed-detail-label min-w-0 flex-1 break-words text-mini text-secondary">
          <StepLine step={step} stopped={stopped} onOpenFile={onOpenFile} />
        </span>
        {hasFileActions && actionPath ? (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <button
                type="button"
                aria-label={`Actions for ${actionPath}`}
                className="mt-0.5 inline-flex shrink-0 items-center justify-center rounded-control p-0.5 text-tertiary opacity-0 transition-opacity hover:bg-list-hover hover:text-primary focus-visible:opacity-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1 group-hover/trail-row:opacity-100 group-focus-within/trail-row:opacity-100 data-[state=open]:opacity-100"
              >
                <MoreHorizontal className="size-3.5" aria-hidden="true" />
              </button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-48">
              {onOpenFile ? (
                <DropdownMenuItem onSelect={() => onOpenFile(actionPath)}>
                  <FileText aria-hidden="true" />
                  Open file
                </DropdownMenuItem>
              ) : null}
              {onRevealFile ? (
                <DropdownMenuItem
                  onSelect={() => {
                    void Promise.resolve(onRevealFile(actionPath)).catch(() => undefined);
                  }}
                >
                  <FolderOpen aria-hidden="true" />
                  {IS_MAC ? "Show in Finder" : "Show in folder"}
                </DropdownMenuItem>
              ) : null}
            </DropdownMenuContent>
          </DropdownMenu>
        ) : null}
      </div>
      {canInspectOutput && expanded && streamId && isToolStep(step) ? (
        <CommandOutputPanel streamId={streamId} toolCallId={step.toolCallId} />
      ) : null}
    </div>
  );
});

interface ActivityFeedProps {
  timeline: GenerationTimeline | null;
  animate?: boolean;
  mode?: WorkDetailsMode;
  retainDetails?: boolean;
  onOpenFile?: (path: string) => void;
  onRevealFile?: (path: string) => void | Promise<void>;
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
    onOpenFile,
    onRevealFile,
  }: ActivityFeedProps) {
    const environmentActions = useOptionalEnvironmentActions();
    const effectiveOpenFile = onOpenFile ?? environmentActions?.openFile;
    const effectiveRevealFile = onRevealFile ?? environmentActions?.revealFile;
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
                    step={step}
                    stopped={isStoppedByUser(visible, step)}
                    streamId={visible.generationId}
                    onOpenFile={effectiveOpenFile}
                    onRevealFile={effectiveRevealFile}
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
    );
  },
  (prev, next) =>
    areTimelinesEquivalent(prev.timeline, next.timeline) &&
    (prev.animate ?? true) === (next.animate ?? true) &&
    (prev.mode ?? "standard") === (next.mode ?? "standard") &&
    (prev.retainDetails ?? false) === (next.retainDetails ?? false) &&
    prev.onOpenFile === next.onOpenFile &&
    prev.onRevealFile === next.onRevealFile,
);
