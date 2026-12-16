import * as React from "react";
import { secondClock } from "../lib/second-clock";
import { ArrowLeft } from "lucide-react";
import { cn } from "../lib/ui-utils";
import {
  activeSubagentContextUsage,
  useSubagentContextUsage,
  type SubagentContextUsageByRunId,
} from "../lib/subagent-context-usage-store";
import {
  deriveSubagentRunPresentation,
  resolveSubagentSelection as resolveRunViewSelection,
  splitSubagentRunViews,
  type SubagentRunPresentation,
  type SubagentRunView,
} from "../lib/subagent-view-state";
import {
  focusSubagentRosterRun,
  shouldRestoreSubagentDetailFocus,
  subagentDetailAnnouncement,
  subagentDetailFocusFrame,
  subagentDetailPendingLoading,
  subagentDetailPresentation,
  subagentDetailRestoreRunId,
  subagentPanelBreakpointFocusTarget,
  subagentPanelOwnerKey,
  type SubagentPanelBreakpointFocusTarget,
  type SubagentPanelFocusSurface,
  type SubagentDetailAnnouncementState,
} from "../lib/subagent-panel-state";
import type { SubagentEffectActivityV1, SubagentRunSnapshot } from "../shared/subagent-runs";
import type { SubagentPendingEscalationView } from "../shared/subagent-escalations";
import { SubagentMark, subagentStateLabel } from "./subagent-chips";
import { SubagentDetail } from "./subagent-detail";
import { SubagentHelperChat, type SubagentHelperChatApproval } from "./subagent-helper-chat";
import type { MergedSubagentTranscript } from "../shared/subagent-transcript";
import {
  SubagentOwnerFocusBoundary,
  useSubagentSelectionRestoreRunRepair,
} from "./subagent-owner-focus-boundary";
import { SubagentRoster } from "./subagent-roster";
import {
  SUBAGENT_TRANSCRIPT_REFRESH_ERROR,
  subagentHelperTranscriptRefetchReason,
} from "../lib/subagent-helper-chat-state";
import { Button, Callout, Text } from "./ui";

export function resolveSubagentSelection(
  runs: readonly SubagentRunView[],
  requestedRunId: string | null | undefined,
): string | null {
  return resolveRunViewSelection(requestedRunId ?? undefined, runs) ?? null;
}

/** What the panel needs to show a helper's own conversation. */
export interface SubagentsPanelHelperChat {
  /** The saved conversation merged with what has streamed since. */
  transcriptFor: (runId: string) => MergedSubagentTranscript;
  approvalFor?: (run: SubagentRunSnapshot) => SubagentHelperChatApproval | null;
  onAskRetry?: (text: string) => void;
  onExpand?: (runId: string, opener: HTMLElement) => void;
  /** Close the side panel. */
  onClose?: () => void;
  /** The helper whose chat fills the main pane; the panel shows a placeholder for it. */
  expandedRunId?: string | null;
  /** Return the expanded helper chat to this panel. */
  onCollapse?: () => void;
  /** Whether this window receives the helper's streamed updates. */
  streamingHere?: (runId: string) => boolean;
  /**
   * Read the helper's saved conversation again, once per reason (see
   * `subagentHelperTranscriptRefetchReason`).
   */
  onTranscriptIncomplete?: (runId: string, reason: string) => void;
  /** The helper's last saved-conversation read failed. */
  transcriptRefreshFailed?: (runId: string) => boolean;
  onRetryTranscript?: (runId: string) => void;
  /** Bring focus to the main chat's approval card without leaving this panel. */
  onFocusMainApproval?: () => void;
  /** Whether a helper this one started is still active. */
  hasActiveHelpers?: (runId: string) => boolean;
}

export interface SubagentsPanelProps {
  chatId: string | null;
  workspaceId: string | null;
  runs: readonly SubagentRunView[];
  handoffSnapshots?: readonly SubagentRunSnapshot[];
  selectedRunSnapshot?: SubagentRunSnapshot | null;
  detailLoading?: boolean;
  detailError?: string | null;
  effectActivity?: readonly SubagentEffectActivityV1[];
  selectedRunId?: string | null;
  defaultSelectedRunId?: string | null;
  onSelectedRunChange?: (runId: string) => void;
  onRetryDetail?: (runId: string) => void;
  onStopRun?: (run: SubagentRunSnapshot) => Promise<void> | void;
  onSteerRun?: (run: SubagentRunSnapshot, instruction: string) => Promise<void> | void;
  onDetachRun?: (run: SubagentRunSnapshot) => Promise<void> | void;
  onRetryRun?: (run: SubagentRunSnapshot) => Promise<void> | void;
  onResumeWorkflow?: (workflowId: string) => Promise<void> | void;
  resumingWorkflowIds?: readonly string[];
  onDiscardWorktree?: (run: SubagentRunSnapshot) => Promise<void> | void;
  onReadWorktreeDiff?: (
    run: SubagentRunSnapshot,
  ) => Promise<import("../lib/ipc").SubagentWorktreeDiffResult>;
  pendingEscalations?: readonly SubagentPendingEscalationView[];
  onAnswerEscalation?: (
    escalation: SubagentPendingEscalationView,
    reply: string,
  ) => Promise<void> | void;
  stopPendingRunIds?: readonly string[];
  stopErrorsByRunId?: Readonly<Record<string, string>>;
  onDetailAnnouncement?: (ownerKey: string, message: string) => void;
  detailRequestVersion?: number;
  active?: boolean;
  compact?: boolean;
  /**
   * Live child context readings keyed by run id. When omitted, the panel reads
   * the shared `chat:subagent-context` store for `chatId`.
   */
  contextUsageByRunId?: SubagentContextUsageByRunId;
  ownerReplacementFallbackFocusTarget?: () => HTMLElement | null;
  /** Show a helper's conversation when one is saved or streaming; otherwise the summary. */
  helperChat?: SubagentsPanelHelperChat;
  className?: string;
}

function matchingDetailSnapshot(
  selectedRun: SubagentRunView | null,
  selectedRunSnapshot: SubagentRunSnapshot | null | undefined,
): SubagentRunSnapshot | null {
  if (!selectedRun) return null;
  const loaded =
    selectedRunSnapshot?.runId === selectedRun.runId &&
    selectedRunSnapshot.generationId === selectedRun.generationId
      ? selectedRunSnapshot
      : undefined;
  const live = selectedRun.snapshot;
  if (!loaded) return live ?? null;
  if (!live) return loaded;
  return loaded.revision > live.revision ? loaded : live;
}

function SubagentDetailPending({
  run,
  loading,
  unavailable,
  onRetry,
  ref: headingRef,
}: {
  run: SubagentRunView;
  loading: boolean;
  unavailable: boolean;
  onRetry?: () => void;
  ref?: React.Ref<HTMLHeadingElement>;
}) {
  const state = subagentStateLabel(run.state);
  return (
    <article
      className="h-full min-h-0 overflow-y-auto px-4 py-4"
      aria-busy={loading ? true : undefined}
    >
      <div className="mx-auto flex w-full max-w-2xl flex-col gap-4">
        <header className="flex min-w-0 items-start gap-2.5">
          <SubagentMark role={run.role} state={run.state} className="mt-0.5" />
          <span className="min-w-0 flex-1">
            <h2
              ref={headingRef}
              tabIndex={-1}
              data-subagent-detail-heading="true"
              className="break-words text-strong font-medium text-primary outline-none"
            >
              {run.label}
            </h2>
            <Text as="p" variant="small" color="secondary" className="mt-0.5">
              {run.role === "unknown" ? "Subagent" : run.role} · {state}
            </Text>
          </span>
        </header>
        {loading ? (
          <Text as="p" variant="regular" color="secondary">
            Loading subagent activity…
          </Text>
        ) : unavailable ? (
          <Callout role="note" data-subagent-detail-unavailable="true">
            <Text variant="small-strong">Details unavailable</Text>
            <Text as="p" variant="small" color="secondary">
              Aiden could not load the saved activity for this subagent.
            </Text>
            {onRetry ? (
              <Button
                variant="muted"
                size="small"
                onClick={onRetry}
                aria-label={`Retry loading details for ${run.label}`}
                className="mt-3 motion-reduce:transition-none"
              >
                Retry
              </Button>
            ) : null}
          </Callout>
        ) : null}
      </div>
    </article>
  );
}

function OwnedSubagentsPanel({
  chatId,
  workspaceId,
  runs,
  handoffSnapshots = [],
  selectedRunSnapshot,
  detailLoading = false,
  detailError = null,
  effectActivity = [],
  selectedRunId,
  defaultSelectedRunId,
  onSelectedRunChange,
  onRetryDetail,
  onStopRun,
  onSteerRun,
  onDetachRun,
  onRetryRun,
  onResumeWorkflow,
  resumingWorkflowIds = [],
  onDiscardWorktree,
  onReadWorktreeDiff,
  pendingEscalations = [],
  onAnswerEscalation,
  stopPendingRunIds = [],
  stopErrorsByRunId = {},
  onDetailAnnouncement,
  detailRequestVersion = 0,
  active = true,
  compact = false,
  contextUsageByRunId,
  helperChat,
  className,
}: SubagentsPanelProps) {
  const ownerKey = subagentPanelOwnerKey(chatId, workspaceId);
  const liveContextUsage = useSubagentContextUsage(chatId);
  const readings = contextUsageByRunId ?? liveContextUsage;
  const activeContextUsage = React.useMemo(
    () => activeSubagentContextUsage(runs, readings),
    [readings, runs],
  );
  const controlled = selectedRunId !== undefined;
  const [internalSelection, setInternalSelection] = React.useState<string | null>(
    resolveSubagentSelection(runs, defaultSelectedRunId),
  );
  const [compactView, setCompactView] = React.useState<"roster" | "detail">("roster");
  const [now, setNow] = React.useState(() => Date.now());
  const panelRef = React.useRef<HTMLDivElement | null>(null);
  const detailHeadingRef = React.useRef<HTMLHeadingElement | null>(null);
  const detailRegionOwnsFocusRef = React.useRef(false);
  const previousDetailFocusFrameRef = React.useRef<string | null>(null);
  const previousAnnouncementStateRef = React.useRef<SubagentDetailAnnouncementState | null>(null);
  const restoreRunIdRef = React.useRef<string | null>(null);
  const handledDetailRequestVersionRef = React.useRef(detailRequestVersion);
  const previousCompactRef = React.useRef(compact);
  const focusedSurfaceRef = React.useRef<SubagentPanelFocusSurface>(null);
  const pendingBreakpointFocusRef = React.useRef<SubagentPanelBreakpointFocusTarget>(null);
  const requestedSelection = controlled ? selectedRunId : internalSelection;
  const selection = resolveSubagentSelection(runs, requestedSelection);
  const selectedRun = runs.find((run) => run.runId === selection) ?? null;
  useSubagentSelectionRestoreRunRepair(restoreRunIdRef, selectedRun?.runId ?? null, runs);
  const detailSnapshot = matchingDetailSnapshot(selectedRun, selectedRunSnapshot);
  const hasActiveRuns = splitSubagentRunViews(runs).active.length > 0;
  const stopPendingRunIdSet = React.useMemo(() => new Set(stopPendingRunIds), [stopPendingRunIds]);
  const resumingWorkflowIdSet = React.useMemo(
    () => new Set(resumingWorkflowIds),
    [resumingWorkflowIds],
  );
  const presentationByRunId = React.useMemo(
    () =>
      new Map<string, SubagentRunPresentation>(
        runs.map((run) => [
          run.runId,
          stopPendingRunIdSet.has(run.runId)
            ? { state: "stopping", label: "Stopping…" }
            : deriveSubagentRunPresentation(run, handoffSnapshots, now, 120_000),
        ]),
      ),
    [handoffSnapshots, now, runs, stopPendingRunIdSet],
  );
  const selectedPresentation = selectedRun ? presentationByRunId.get(selectedRun.runId) : undefined;
  const hasUndelayedHandoff = React.useMemo(
    () => [...presentationByRunId.values()].some(({ state }) => state === "saving"),
    [presentationByRunId],
  );
  const pendingDetailLoading = subagentDetailPendingLoading(
    selectedRun !== null,
    detailSnapshot !== null,
    detailLoading,
    detailError,
  );
  const detailFocusFrame = selectedRun
    ? `${compact ? `compact:${compactView}` : "wide"}:${subagentDetailFocusFrame(
        selectedRun,
        detailSnapshot !== null,
        pendingDetailLoading,
        detailRequestVersion,
      )}`
    : null;
  const detailLifecyclePresentation =
    subagentDetailPresentation(
      selectedRun !== null,
      detailSnapshot !== null,
      pendingDetailLoading,
    ) ?? "unavailable";
  const savedDetail = Boolean(selectedRun?.referenceMessageId);
  const savedDetailRefreshing = savedDetail && detailSnapshot !== null && detailLoading;
  const savedDetailRefreshError = savedDetail && detailSnapshot !== null ? detailError : null;
  const selectedStopPending = Boolean(selectedRun && stopPendingRunIdSet.has(selectedRun.runId));
  const selectedStopError = selectedRun ? (stopErrorsByRunId[selectedRun.runId] ?? null) : null;
  const detailAnnouncementPresentation: SubagentDetailAnnouncementState["presentation"] =
    selectedStopPending
      ? "stopping"
      : selectedStopError
        ? "stop_failed"
        : selectedPresentation?.state === "saving" || selectedPresentation?.state === "save_delayed"
          ? selectedPresentation.state
          : savedDetailRefreshing
            ? "refreshing"
            : savedDetailRefreshError
              ? "refresh_failed"
              : detailLifecyclePresentation;
  const detailVisible = Boolean(selectedRun && (!compact || compactView === "detail"));
  const detailAnnouncementState: SubagentDetailAnnouncementState | null =
    selectedRun && detailVisible
      ? {
          ownerKey,
          runId: selectedRun.runId,
          label: selectedRun.label,
          saved: savedDetail,
          presentation: detailAnnouncementPresentation,
          ...(selectedPresentation?.label ? { statusLabel: selectedPresentation.label } : {}),
          ...(detailSnapshot?.activity ? { activity: detailSnapshot.activity } : {}),
        }
      : null;

  React.useEffect(() => {
    if (!active || (!hasActiveRuns && !hasUndelayedHandoff)) return;
    const unsubscribe = secondClock.subscribe(() => setNow(secondClock.getSnapshot()));
    setNow(secondClock.getSnapshot());
    return unsubscribe;
  }, [active, hasActiveRuns, hasUndelayedHandoff]);

  const selectedRunRef = React.useRef(selectedRun);
  selectedRunRef.current = selectedRun;
  const activeSelectedRunId = selectedRun?.runId;

  React.useLayoutEffect(() => {
    if (detailRequestVersion <= handledDetailRequestVersionRef.current) return;
    const currentSelectedRun = selectedRunRef.current;
    if (!active || !activeSelectedRunId || !currentSelectedRun) return;
    handledDetailRequestVersionRef.current = detailRequestVersion;
    restoreRunIdRef.current = subagentDetailRestoreRunId(currentSelectedRun);
    if (compact) setCompactView("detail");
  }, [active, activeSelectedRunId, compact, detailRequestVersion]);

  React.useLayoutEffect(() => {
    if (!active || !compact || compactView !== "detail" || !activeSelectedRunId) return;
    detailHeadingRef.current?.focus();
  }, [active, activeSelectedRunId, compact, compactView]);

  React.useLayoutEffect(() => {
    const previousCompact = previousCompactRef.current;
    previousCompactRef.current = compact;
    if (!active) return;
    const target = subagentPanelBreakpointFocusTarget(
      previousCompact,
      compact,
      focusedSurfaceRef.current,
    );
    if (!target) return;
    pendingBreakpointFocusRef.current = target;
    if (compact) setCompactView(target === "detail" && selectedRun ? "detail" : "roster");
  }, [active, compact, selectedRun]);

  React.useLayoutEffect(() => {
    const target = pendingBreakpointFocusRef.current;
    if (!active || !target) return;
    if (target === "detail") {
      if (compact && compactView !== "detail") return;
      detailHeadingRef.current?.focus();
    } else {
      if (compact && compactView !== "roster") return;
      const buttons =
        panelRef.current?.querySelectorAll<HTMLButtonElement>("[data-subagent-run-id]");
      focusSubagentRosterRun(buttons ?? [], restoreRunIdRef.current ?? selection);
    }
    pendingBreakpointFocusRef.current = null;
  }, [active, compact, compactView, selection]);

  React.useLayoutEffect(() => {
    const previousFrame = previousDetailFocusFrameRef.current;
    previousDetailFocusFrameRef.current = detailFocusFrame;
    if (!active) return;
    if (
      shouldRestoreSubagentDetailFocus(
        detailRegionOwnsFocusRef.current,
        previousFrame,
        detailFocusFrame,
      )
    ) {
      detailHeadingRef.current?.focus();
    }
  }, [active, detailFocusFrame]);

  const detailAnnouncementStateRef = React.useRef(detailAnnouncementState);
  detailAnnouncementStateRef.current = detailAnnouncementState;

  React.useEffect(() => {
    if (!active) return;
    const nextAnnouncementState = detailAnnouncementStateRef.current;
    const previous = previousAnnouncementStateRef.current;
    previousAnnouncementStateRef.current = nextAnnouncementState;
    const message = subagentDetailAnnouncement(previous, nextAnnouncementState);
    if (message) onDetailAnnouncement?.(ownerKey, message);
  }, [
    active,
    detailAnnouncementState?.activity,
    detailAnnouncementState?.label,
    detailAnnouncementState?.ownerKey,
    detailAnnouncementState?.presentation,
    detailAnnouncementState?.runId,
    detailAnnouncementState?.saved,
    detailAnnouncementState?.statusLabel,
    onDetailAnnouncement,
    ownerKey,
  ]);

  const selectRun = (runId: string, trigger: HTMLButtonElement) => {
    restoreRunIdRef.current = runId;
    if (!controlled) setInternalSelection(runId);
    onSelectedRunChange?.(runId);
    if (compact) setCompactView("detail");
    else trigger.focus();
  };

  const showRoster = () => {
    setCompactView("roster");
    if (typeof window === "undefined") return;
    window.requestAnimationFrame(() => {
      const buttons =
        panelRef.current?.querySelectorAll<HTMLButtonElement>("[data-subagent-run-id]");
      focusSubagentRosterRun(buttons ?? [], restoreRunIdRef.current);
    });
  };

  const helperTranscript =
    helperChat && detailSnapshot ? helperChat.transcriptFor(detailSnapshot.runId) : null;
  // A gap in the streamed updates, a running helper opened before anything
  // reached this window, or a run that moved while its updates stream to
  // another window, is read once per reason.
  const helperRefetchReason =
    helperTranscript && detailSnapshot
      ? subagentHelperTranscriptRefetchReason(
          detailSnapshot,
          helperTranscript,
          helperChat?.streamingHere?.(detailSnapshot.runId) ?? true,
        )
      : null;
  const transcriptRefreshFailed = Boolean(
    detailSnapshot && helperChat?.transcriptRefreshFailed?.(detailSnapshot.runId),
  );
  const helperRefreshError =
    savedDetailRefreshError ?? (transcriptRefreshFailed ? SUBAGENT_TRANSCRIPT_REFRESH_ERROR : null);
  const retryHelperRefresh = (runId: string) => {
    if (savedDetailRefreshError) onRetryDetail?.(runId);
    else helperChat?.onRetryTranscript?.(runId);
  };
  const canRetryHelperRefresh = savedDetailRefreshError
    ? Boolean(onRetryDetail)
    : Boolean(helperChat?.onRetryTranscript);
  const helperExpandedHere =
    Boolean(helperChat?.expandedRunId) && helperChat?.expandedRunId === detailSnapshot?.runId;
  const onTranscriptIncomplete = helperChat?.onTranscriptIncomplete;
  const helperRefetchRunId = helperRefetchReason ? detailSnapshot?.runId : undefined;
  React.useEffect(() => {
    if (!active || !helperRefetchRunId || !helperRefetchReason) return;
    onTranscriptIncomplete?.(helperRefetchRunId, helperRefetchReason);
  }, [active, helperRefetchRunId, helperRefetchReason, onTranscriptIncomplete]);

  const detailRegion = selectedRun ? (
    <div
      className="min-h-0 min-w-0 flex-1"
      data-subagent-detail-region="true"
      onFocusCapture={() => {
        detailRegionOwnsFocusRef.current = true;
      }}
      onBlurCapture={(event) => {
        const nextTarget = event.relatedTarget;
        detailRegionOwnsFocusRef.current =
          nextTarget instanceof Node && event.currentTarget.contains(nextTarget);
      }}
    >
      {detailSnapshot && helperExpandedHere ? (
        <section
          key={`${detailSnapshot.runId}:expanded`}
          className="flex h-full min-h-0 flex-col items-center justify-center gap-3 px-6 py-10 text-center"
          data-subagent-helper-expanded-placeholder="true"
        >
          <h2
            ref={detailHeadingRef}
            tabIndex={-1}
            data-subagent-detail-heading="true"
            className="rounded-sm text-strong font-medium text-primary outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
          >
            Showing in the main chat
          </h2>
          <Text as="p" variant="small" color="secondary" className="max-w-sm break-words">
            {`\u201c${detailSnapshot.label}\u201d is open in the main chat.`}
          </Text>
        </section>
      ) : detailSnapshot && helperChat && helperTranscript?.transcript ? (
        <SubagentHelperChat
          key={detailSnapshot.runId}
          ref={detailHeadingRef}
          run={detailSnapshot}
          transcript={helperTranscript.transcript}
          presentation={selectedPresentation}
          approval={helperChat.approvalFor?.(detailSnapshot) ?? null}
          onFocusMainApproval={helperChat.onFocusMainApproval}
          hasActiveHelpers={helperChat.hasActiveHelpers?.(detailSnapshot.runId) ?? false}
          onStop={onStopRun}
          stopPending={selectedStopPending}
          stopError={selectedStopError}
          onSteer={onSteerRun}
          onDetach={onDetachRun}
          onRetry={onRetryRun}
          onDiscardWorktree={onDiscardWorktree}
          onReadWorktreeDiff={onReadWorktreeDiff}
          pendingEscalation={
            pendingEscalations.find((entry) => entry.runId === detailSnapshot.runId) ?? null
          }
          onAnswerEscalation={onAnswerEscalation}
          onAskRetry={helperChat.onAskRetry}
          onExpand={
            helperChat.onExpand
              ? (opener) => helperChat.onExpand?.(detailSnapshot.runId, opener)
              : undefined
          }
          onClose={helperChat.onClose}
          refreshError={helperRefreshError}
          onRetryRefresh={
            canRetryHelperRefresh ? () => retryHelperRefresh(selectedRun.runId) : undefined
          }
          contextUsage={activeContextUsage.get(detailSnapshot.runId)}
          now={now}
        />
      ) : detailSnapshot ? (
        <SubagentDetail
          key={detailSnapshot.runId}
          ref={detailHeadingRef}
          run={detailSnapshot}
          effectActivity={effectActivity}
          onStop={onStopRun}
          stopPending={selectedStopPending}
          stopError={selectedStopError}
          presentation={selectedPresentation}
          refreshing={savedDetailRefreshing}
          refreshError={helperRefreshError}
          refreshErrorKind={savedDetailRefreshError ? "detail" : "conversation"}
          onRetryRefresh={
            canRetryHelperRefresh ? () => retryHelperRefresh(selectedRun.runId) : undefined
          }
          now={now}
          contextUsage={activeContextUsage.get(detailSnapshot.runId)}
        />
      ) : (
        <SubagentDetailPending
          ref={detailHeadingRef}
          run={selectedRun}
          loading={pendingDetailLoading}
          unavailable={!pendingDetailLoading}
          onRetry={onRetryDetail ? () => onRetryDetail(selectedRun.runId) : undefined}
        />
      )}
    </div>
  ) : null;

  return (
    <div
      ref={panelRef}
      className={cn("flex h-full min-h-0 flex-col bg-popover text-primary", className)}
      data-subagents-layout={compact ? "compact" : "wide"}
      data-subagents-owner={ownerKey}
      onFocusCapture={(event) => {
        const target = event.target;
        if (!(target instanceof Element)) return;
        if (target.closest("[data-subagent-back]")) {
          focusedSurfaceRef.current = "back";
        } else if (target.closest("[data-subagent-detail-region]")) {
          focusedSurfaceRef.current = "detail";
        } else if (target.closest("[data-subagent-run-id]")) {
          focusedSurfaceRef.current = "roster";
        }
      }}
      onBlurCapture={(event) => {
        const nextTarget = event.relatedTarget;
        if (!(nextTarget instanceof Node) || !event.currentTarget.contains(nextTarget)) {
          focusedSurfaceRef.current = null;
        }
      }}
    >
      {runs.length === 0 ? (
        <div className="m-auto flex flex-col items-center justify-center px-6 py-10 text-center">
          <Text
            as="h2"
            variant="strong"
            tabIndex={-1}
            data-subagent-empty-heading="true"
            className="outline-none"
          >
            No subagents yet
          </Text>
          <Text as="p" variant="small" color="secondary" className="mt-1 max-w-sm">
            Subagents used by this conversation will appear here.
          </Text>
        </div>
      ) : compact ? (
        compactView === "detail" && selectedRun ? (
          <div className="flex min-h-0 flex-1 flex-col">
            <div className="shrink-0 border-b border-separator px-2 py-2">
              <Button
                variant="transparent"
                size="small"
                onClick={showRoster}
                data-subagent-back="true"
                className="motion-reduce:transition-none"
              >
                <ArrowLeft aria-hidden="true" className="size-4" />
                Back to subagents
              </Button>
            </div>
            {detailRegion}
          </div>
        ) : (
          <SubagentRoster
            runs={runs}
            selectedRunId={selection}
            onSelect={selectRun}
            onResumeWorkflow={onResumeWorkflow}
            resumingWorkflowIds={resumingWorkflowIdSet}
            presentationByRunId={presentationByRunId}
            contextUsageByRunId={activeContextUsage}
            className="flex-1"
          />
        )
      ) : (
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          <SubagentRoster
            runs={runs}
            selectedRunId={selection}
            onSelect={selectRun}
            onResumeWorkflow={onResumeWorkflow}
            resumingWorkflowIds={resumingWorkflowIdSet}
            presentationByRunId={presentationByRunId}
            contextUsageByRunId={activeContextUsage}
            className="max-h-44 shrink-0 border-b border-separator"
          />
          {detailRegion}
        </div>
      )}
    </div>
  );
}

/**
 * Chat and workspace identity own all compact navigation and focus state.
 * Keying the implementation remounts it synchronously when either changes, so
 * a previous chat's detail view can never paint or receive focus for a new one.
 */
export function SubagentsPanel(props: SubagentsPanelProps) {
  const ownerKey = subagentPanelOwnerKey(props.chatId, props.workspaceId);
  const replacementKey = JSON.stringify([
    ownerKey,
    props.runs.map((run) => [run.runId, run.generationId]),
  ]);
  return (
    <SubagentOwnerFocusBoundary
      ownerKey={ownerKey}
      replacementKey={replacementKey}
      active={props.active ?? true}
      fallbackFocusTarget={props.ownerReplacementFallbackFocusTarget}
      className="h-full min-h-0"
    >
      <OwnedSubagentsPanel key={ownerKey} {...props} />
    </SubagentOwnerFocusBoundary>
  );
}
