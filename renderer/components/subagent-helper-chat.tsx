import * as React from "react";
import {
  ArrowDownToLine,
  ArrowLeft,
  ArrowUpRight,
  GitBranch,
  Maximize2,
  MoreHorizontal,
  RotateCcw,
  Send,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { cn } from "../lib/ui-utils";
import type { ApprovalPrompt, SubagentWorktreeDiffResult } from "../lib/ipc";
import {
  MAX_SUBAGENT_ESCALATION_REPLY_CHARS,
  type SubagentPendingEscalationView,
} from "../shared/subagent-escalations";
import { prefersReducedMotion } from "../lib/appearance-runtime";
import { pauseWhenUnseen } from "../lib/offscreen-pause";
import type { MainChatWaitingKind } from "../lib/subagent-helper-chat-store";
import {
  subagentDetailGrowthAction,
  subagentDetailIsAwayFromLatest,
  subagentModelDisplay,
} from "../lib/subagent-panel-state";
import {
  SUBAGENT_HELPER_TONE_DOT,
  subagentHelperBlocks,
  subagentHelperIsActive,
  subagentHelperProblem,
  subagentHelperTimeline,
  subagentHelperTone,
  subagentHelperWorkSummary,
} from "../lib/subagent-helper-chat-state";
import {
  subagentModelLine,
  subagentModelName,
  useSubagentModelCatalog,
} from "../lib/subagent-model-name";
import {
  subagentDetachableSnapshot,
  subagentDiscardableWorktreeSnapshot,
  subagentRetryableSnapshot,
  subagentRoleLabel,
  subagentSteerableSnapshot,
  type SubagentRunPresentation,
} from "../lib/subagent-view-state";
import { MAX_SUBAGENT_MANAGEMENT_INSTRUCTION_CHARS } from "../shared/subagent-management-v2";
import {
  activityTimelineFragment,
  assistantPresentationRows,
  isExtractionStep,
  isQuestionnaireStep,
  isRecordingStep,
} from "../lib/assistant-message-presentation";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";
import {
  subagentContextIsApproachingLimit,
  subagentContextUsageLabels,
  type SubagentContextUsageV1,
} from "../shared/subagent-context-usage";
import type {
  SubagentTranscriptMessageEntry,
  SubagentTranscriptV1,
} from "../shared/subagent-transcript";
import { ActivityFeed } from "./activity-feed";
import { AidenActivityMark } from "./aiden-activity-mark";
import { AskUserQuestionRecap } from "./ask-user-question-recap";
import { BrowserRecordingCard } from "./browser-recording-card";
import { ChatApprovalCard, type ChatApprovalDecisionOptions } from "./chat-approval-card";
import { CopyButton } from "./copy-button";
import { SafeMessageBubble } from "./message-bubble";
import { formatSubagentElapsed } from "./subagent-detail";
import { subagentActivityMark, subagentStateLabel } from "./subagent-chips";
import { WebExtractRecap } from "./web-extract-recap";
import { Button, Callout, Text } from "./ui";
import { Tooltip } from "./ui-primitives";

/** The main chat column's insets, so the expanded chat lines up with the composer. */
const EXPANDED_COLUMN = "aiden-dock-inset chat-content-column";
/**
 * The expanded header, bar and footer reserve the same scrollbar gutter as the
 * scrolling body, so a classic scrollbar does not shift the body's text
 * against them.
 */
const EXPANDED_FRAME = "overflow-hidden [scrollbar-gutter:stable]";

export interface SubagentHelperChatApproval {
  prompt: ApprovalPrompt;
  deciding: boolean;
  onDecide: (decision: "allow" | "deny", options?: ChatApprovalDecisionOptions) => void;
  /** Requests the main chat shows before this one; its card shows one at a time. */
  ahead?: number;
}

export interface SubagentHelperChatProps {
  run: SubagentRunSnapshot;
  transcript: SubagentTranscriptV1;
  presentation?: SubagentRunPresentation;
  /**
   * The pending approval this helper is waiting on. The main chat's card is the
   * one to answer; the expanded chat, which covers that card, shows it in full,
   * and the side panel shows a short row that points to it.
   */
  approval?: SubagentHelperChatApproval | null;
  /** Side panel only: move focus to the main chat's approval card. */
  onFocusMainApproval?: () => void;
  onStop?: (run: SubagentRunSnapshot) => Promise<void> | void;
  stopPending?: boolean;
  stopError?: string | null;
  /** Send live steering guidance to an active foreground or background run. */
  onSteer?: (run: SubagentRunSnapshot, instruction: string) => Promise<void> | void;
  /** Detach an active eligible foreground run into the background lane. */
  onDetach?: (run: SubagentRunSnapshot) => Promise<void> | void;
  /** Re-run a terminal or interrupted V2 helper with freshly resolved authority. */
  onRetry?: (run: SubagentRunSnapshot) => Promise<void> | void;
  /** Discard a terminal run's retained managed worktree after explicit confirmation. */
  onDiscardWorktree?: (run: SubagentRunSnapshot) => Promise<void> | void;
  /** Read a bounded, sanitized git diff for this run's managed worktree. */
  onReadWorktreeDiff?: (run: SubagentRunSnapshot) => Promise<SubagentWorktreeDiffResult>;
  /** Active `contact_supervisor` question waiting on a decision or human reply. */
  pendingEscalation?: SubagentPendingEscalationView | null;
  /** Submit a human reply to an active `contact_supervisor` question. */
  onAnswerEscalation?: (
    escalation: SubagentPendingEscalationView,
    reply: string,
  ) => Promise<void> | void;
  /** Put a retry request in the main chat's message box without sending it. */
  onAskRetry?: (text: string) => void;
  /** The chat fills the main pane in place of the main chat's messages. */
  expanded?: boolean;
  onExpand?: (opener: HTMLElement) => void;
  /** Expanded only: return to the main chat. */
  onBack?: () => void;
  /** Side panel only: close the panel. */
  onClose?: () => void;
  /** What the main chat waits on that this chat cannot answer, or null. */
  waitingOnMain?: MainChatWaitingKind | null;
  /** Return to the main chat and put focus on what waits there. */
  onReturnToMain?: () => void;
  /** Helpers this one started are still active, so Stop stops them too. */
  hasActiveHelpers?: boolean;
  /** The saved copy could not be refreshed; what is shown may be out of date. */
  refreshError?: string | null;
  onRetryRefresh?: () => void;
  /** Live context reading; supplied only while the run is active. */
  contextUsage?: SubagentContextUsageV1;
  now?: number;
  className?: string;
  ref?: React.Ref<HTMLHeadingElement>;
}

/**
 * A helper asking to write stays running in its record; while that question is
 * shown inside this chat, the chat says what the helper is waiting on.
 */
function shownState(run: SubagentRunSnapshot, waitingOnApproval: boolean): SubagentRunSnapshot["state"] {
  return waitingOnApproval && subagentHelperIsActive(run.state) ? "needs_attention" : run.state;
}

function statusWord(
  state: SubagentRunSnapshot["state"],
  presentation: SubagentRunPresentation | undefined,
) {
  return presentation?.state === "stopping" ? presentation.label : subagentStateLabel(state);
}

/** What the waiting bar says, and what is announced once when it appears. */
export const MAIN_CHAT_WAITING_TEXT: Record<MainChatWaitingKind, string> = {
  approval: "The main chat needs your approval.",
  question: "The main chat has a question for you.",
};

/**
 * The side panel's approval row; the main card shows queued requests one at a
 * time. The header already says the helper is waiting on you.
 */
function subagentHelperCompactApprovalText(ahead: number): string {
  if (ahead <= 0) return "Needs your approval in the main chat.";
  return `Needs your approval in the main chat, after ${ahead} other ${ahead === 1 ? "request" : "requests"}.`;
}

interface HelperMessageProps {
  runId: string;
  index: number;
  entry: SubagentTranscriptMessageEntry;
  runState: SubagentRunSnapshot["state"];
}

function HelperMessageView({ runId, index, entry, runState }: HelperMessageProps) {
  const timeline = subagentHelperTimeline(runId, index, entry, runState);
  const running = timeline.status === "running";
  const rows = assistantPresentationRows(entry.text, timeline);
  if (!rows) {
    const activity = timeline.steps.length
      ? activityTimelineFragment(
          timeline,
          timeline.steps.filter((step) => !isQuestionnaireStep(step)),
        )
      : null;
    return (
      <>
        <ActivityFeed timeline={activity} animate={running} />
        {timeline.steps.filter(isExtractionStep).map((step) => (
          <WebExtractRecap key={`extraction-${step.id}`} recap={step.extraction} />
        ))}
        {timeline.steps.filter(isRecordingStep).map((step) => (
          <BrowserRecordingCard key={`recording-${step.id}`} recording={step.recording} />
        ))}
        {timeline.steps.filter(isQuestionnaireStep).map((step) => (
          <AskUserQuestionRecap key={`questionnaire-${step.id}`} recap={step.questionnaire} />
        ))}
        {entry.text.trim() ? (
          <SafeMessageBubble
            imageScope={runId}
            role="assistant"
            content={entry.text}
            showCopy={false}
          />
        ) : null}
      </>
    );
  }
  return (
    <>
      {rows.map((row, rowIndex) => {
        if (row.kind === "reasoning") return null;
        if (row.kind === "questionnaire") {
          return <AskUserQuestionRecap key={row.key} recap={row.step.questionnaire} />;
        }
        if (row.kind === "extraction") {
          return <WebExtractRecap key={row.key} recap={row.step.extraction} />;
        }
        if (row.kind === "recording") {
          return <BrowserRecordingCard key={row.key} recording={row.step.recording} />;
        }
        if (row.kind === "activity") {
          return (
            <ActivityFeed
              key={row.key}
              timeline={activityTimelineFragment(timeline, row.steps)}
              animate={running}
            />
          );
        }
        return (
          <SafeMessageBubble
            key={row.key}
            imageScope={runId}
            role="assistant"
            content={row.content}
            textClosed={rowIndex < rows.length - 1}
            showCopy={false}
          />
        );
      })}
    </>
  );
}

/**
 * A finished message never changes, so a streamed token in the newest message
 * does not redraw the ones before it.
 */
function sameHelperMessage(previous: HelperMessageProps, next: HelperMessageProps): boolean {
  if (previous.runId !== next.runId || previous.index !== next.index) return false;
  const before = previous.entry;
  const after = next.entry;
  if (
    before.finishedAt !== undefined &&
    before.finishedAt === after.finishedAt &&
    before.text === after.text &&
    before.steps.length === after.steps.length
  ) {
    return true;
  }
  return before === after && previous.runState === next.runState;
}

const HelperMessage = React.memo(HelperMessageView, sameHelperMessage);

export interface SubagentEscalationCardProps {
  escalation: SubagentPendingEscalationView;
  onAnswer: (escalation: SubagentPendingEscalationView, reply: string) => Promise<void> | void;
  /** Show the helper's name/role header when rendered outside its own pane (e.g. main chat). */
  showHelperLabel?: boolean;
  onOpenHelper?: (runId: string) => void;
  className?: string;
}

/**
 * Inline question card for a helper blocked on `contact_supervisor`.
 * Intentionally distinct from tool approval prompts: it presents the helper's
 * question, optional quick-choice pills, and a free-form reply input.
 */
export function SubagentEscalationCard({
  escalation,
  onAnswer,
  showHelperLabel = false,
  onOpenHelper,
  className,
}: SubagentEscalationCardProps) {
  const [customReply, setCustomReply] = React.useState("");
  const [submitting, setSubmitting] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);

  React.useEffect(() => {
    setCustomReply("");
    setSubmitting(false);
    setError(null);
  }, [escalation.escalationId]);

  const submitReply = React.useCallback(
    async (rawReply: string) => {
      const trimmed = rawReply.trim();
      if (!trimmed || submitting) return;
      setSubmitting(true);
      setError(null);
      try {
        await onAnswer(escalation, trimmed);
        setCustomReply("");
      } catch (err) {
        setError(err instanceof Error ? err.message : "Could not send reply.");
      } finally {
        setSubmitting(false);
      }
    },
    [escalation, onAnswer, submitting],
  );

  const helperName = escalation.label?.trim() || "Helper";
  const heading =
    escalation.kind === "need_decision"
      ? showHelperLabel
        ? `${helperName} needs a decision`
        : "Helper needs a decision"
      : showHelperLabel
        ? `${helperName} has a question`
        : "Helper has a question";

  return (
    <div
      data-testid="subagent-escalation-card"
      data-escalation-id={escalation.escalationId}
      data-escalation-kind={escalation.kind}
      role="region"
      aria-label={heading}
      className={cn("rounded-xl bg-well p-3 space-y-2.5", className)}
    >
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="inline-flex items-center rounded-md bg-status-warning-surface px-1.5 py-0.5 text-[11px] font-medium text-status-warning">
              {escalation.kind === "need_decision" ? "Decision needed" : "Question"}
            </span>
            <Text variant="small-strong" className="text-text-primary">
              {heading}
            </Text>
          </div>
          <Text variant="small" className="text-text-primary whitespace-pre-wrap break-words">
            {escalation.summary}
          </Text>
        </div>
        {showHelperLabel && onOpenHelper && (
          <Button
            type="button"
            variant="transparent"
            size="small"
            className="shrink-0 h-7 px-2 text-xs text-text-secondary"
            onClick={() => onOpenHelper(escalation.runId)}
          >
            Inspect
          </Button>
        )}
      </div>

      {escalation.options && escalation.options.length > 0 && (
        <div className="flex flex-wrap gap-1.5" role="group" aria-label="Suggested replies">
          {escalation.options.map((option) => (
            <Button
              key={option}
              type="button"
              variant="muted"
              size="small"
              disabled={submitting}
              onClick={() => {
                void submitReply(option);
              }}
              className="h-auto min-h-[28px] py-1 px-2.5 text-xs text-left whitespace-normal"
            >
              {option}
            </Button>
          ))}
        </div>
      )}

      <form
        className="flex items-center gap-1.5"
        onSubmit={(event) => {
          event.preventDefault();
          void submitReply(customReply);
        }}
      >
        <input
          type="text"
          value={customReply}
          onChange={(event) => {
            setCustomReply(event.target.value);
            if (error) setError(null);
          }}
          maxLength={MAX_SUBAGENT_ESCALATION_REPLY_CHARS}
          disabled={submitting}
          placeholder="Reply to this helper..."
          aria-label={`Reply to ${helperName}`}
          className="h-8 min-w-0 flex-1 rounded-lg border border-line-subtle bg-input px-2.5 text-xs text-text-primary placeholder:text-text-tertiary focus:outline-none disabled:opacity-50"
        />
        <Button
          type="submit"
          variant="accent"
          size="small"
          disabled={submitting || !customReply.trim()}
          className="h-8 px-2.5 text-xs shrink-0"
        >
          <Send className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{submitting ? "Sending…" : "Reply"}</span>
        </Button>
      </form>

      {error && (
        <Text variant="small" role="alert" className="text-status-danger">
          {error}
        </Text>
      )}
    </div>
  );
}

/**
 * One helper's own conversation: what it was asked, what it said and the
 * steps it took, in the main chat's message style.
 */
export function SubagentHelperChat({
  run,
  transcript,
  presentation,
  approval = null,
  onFocusMainApproval,
  onStop,
  stopPending = false,
  stopError = null,
  onSteer,
  onDetach,
  onRetry,
  onDiscardWorktree,
  onReadWorktreeDiff,
  pendingEscalation = null,
  onAnswerEscalation,
  onAskRetry,
  expanded = false,
  onExpand,
  onBack,
  onClose,
  waitingOnMain = null,
  onReturnToMain,
  hasActiveHelpers = false,
  refreshError = null,
  onRetryRefresh,
  contextUsage,
  now = Date.now(),
  className,
  ref: headingRef,
}: SubagentHelperChatProps) {
    const headingId = React.useId();
    const detailsId = React.useId();
    const scrollRef = React.useRef<HTMLDivElement | null>(null);
    const detailsRef = React.useRef<HTMLElement | null>(null);
    const userNavigatedRef = React.useRef(false);
    const followGrowthRef = React.useRef(false);
    const previousRef = React.useRef<{ runId: string; revision: number } | null>(null);
    const [awayFromLatest, setAwayFromLatest] = React.useState(false);
    const [detailsOpen, setDetailsOpen] = React.useState(false);
    const [steerText, setSteerText] = React.useState("");
    const [steerBusy, setSteerBusy] = React.useState(false);
    const [actionBusy, setActionBusy] = React.useState<"detach" | "retry" | "discard" | null>(null);
    const [actionError, setActionError] = React.useState<string | null>(null);
    const [confirmDiscardOpen, setConfirmDiscardOpen] = React.useState(false);
    const [diffOpen, setDiffOpen] = React.useState(false);
    const [diffLoading, setDiffLoading] = React.useState(false);
    const [diffData, setDiffData] = React.useState<SubagentWorktreeDiffResult | null>(null);
    const [diffError, setDiffError] = React.useState<string | null>(null);
    const state = shownState(run, approval !== null || pendingEscalation !== null);
    const tone = subagentHelperTone(state);
    const active = subagentHelperIsActive(run.state);
    const status = statusWord(state, presentation);
    const role = subagentRoleLabel(run.role);
    const endedAt = run.finishedAt ?? now;
    const modelDisplay = subagentModelDisplay(run);
    const catalog = useSubagentModelCatalog();
    const modelLine = subagentModelLine(run, catalog);
    const modelName = subagentModelName(run, catalog);
    const summary = React.useMemo(() => subagentHelperWorkSummary(transcript), [transcript]);
    const blocks = React.useMemo(() => subagentHelperBlocks(transcript), [transcript]);
    const problem = subagentHelperProblem(run, summary, { trimmed: transcript.trimmed });
    const canStop = run.version === 2 && active && onStop;
    const canSteer = Boolean(onSteer && subagentSteerableSnapshot(run));
    const canDetach = Boolean(onDetach && subagentDetachableSnapshot(run));
    const canRetry = Boolean(onRetry && subagentRetryableSnapshot(run));
    const worktreeSummary = run.version === 2 ? run.worktreeSummary : undefined;
    const canDiscardWorktree = Boolean(
      onDiscardWorktree && subagentDiscardableWorktreeSnapshot(run),
    );
    const canViewWorktreeDiff = Boolean(
      onReadWorktreeDiff &&
        worktreeSummary &&
        worktreeSummary.disposition !== "cleaned" &&
        worktreeSummary.disposition !== "discarded",
    );
    const stopText = hasActiveHelpers ? "Stop all" : "Stop";
    const working = !approval && (run.state === "running" || run.state === "queued" || run.state === "starting");
    const growthRevision = transcript.revision * 1_000_000 + run.revision;

    React.useEffect(() => {
      setSteerText("");
      setSteerBusy(false);
      setActionBusy(null);
      setActionError(null);
      setConfirmDiscardOpen(false);
      setDiffOpen(false);
      setDiffLoading(false);
      setDiffData(null);
      setDiffError(null);
    }, [run.runId]);

    const invokeStop = async () => {
      if (stopPending || !onStop) return;
      try {
        await onStop(run);
      } catch {
        // The owner keeps and shows stop failures through stopError.
      }
    };

    const invokeSteer = async (event: React.FormEvent) => {
      event.preventDefault();
      const trimmed = steerText.trim();
      if (!onSteer || steerBusy || !trimmed) return;
      setSteerBusy(true);
      setActionError(null);
      try {
        await onSteer(run, trimmed);
        setSteerText("");
      } catch (error) {
        setActionError(
          error instanceof Error ? error.message : "Aiden could not send guidance to this helper.",
        );
      } finally {
        setSteerBusy(false);
      }
    };

    const invokeDetach = async () => {
      if (!onDetach || actionBusy) return;
      setActionBusy("detach");
      setActionError(null);
      try {
        await onDetach(run);
      } catch (error) {
        setActionError(
          error instanceof Error ? error.message : "Aiden could not detach this helper.",
        );
      } finally {
        setActionBusy(null);
      }
    };

    const invokeRetry = async () => {
      if (!onRetry || actionBusy) return;
      setActionBusy("retry");
      setActionError(null);
      try {
        await onRetry(run);
      } catch (error) {
        setActionError(
          error instanceof Error ? error.message : "Aiden could not run this helper again.",
        );
      } finally {
        setActionBusy(null);
      }
    };

    const invokeDiscardWorktree = async () => {
      if (!onDiscardWorktree || actionBusy) return;
      setActionBusy("discard");
      setActionError(null);
      try {
        await onDiscardWorktree(run);
        setConfirmDiscardOpen(false);
        setDiffOpen(false);
        setDiffData(null);
      } catch (error) {
        setActionError(
          error instanceof Error ? error.message : "Aiden could not discard this worktree.",
        );
      } finally {
        setActionBusy(null);
      }
    };

    const toggleWorktreeDiff = async () => {
      if (diffOpen) {
        setDiffOpen(false);
        return;
      }
      setDiffOpen(true);
      if (diffData || !onReadWorktreeDiff || diffLoading) return;
      setDiffLoading(true);
      setDiffError(null);
      try {
        setDiffData(await onReadWorktreeDiff(run));
      } catch (error) {
        setDiffError(
          error instanceof Error ? error.message : "Aiden could not load this worktree diff.",
        );
      } finally {
        setDiffLoading(false);
      }
    };

    const updateScrollPosition = React.useCallback(() => {
      const element = scrollRef.current;
      if (!element) return;
      const away = subagentDetailIsAwayFromLatest(
        element.scrollHeight,
        element.clientHeight,
        element.scrollTop,
      );
      if (!away && userNavigatedRef.current) {
        userNavigatedRef.current = false;
        followGrowthRef.current = true;
      }
      setAwayFromLatest(userNavigatedRef.current && away);
    }, []);

    React.useLayoutEffect(() => {
      const element = scrollRef.current;
      if (!element || typeof window === "undefined") return;
      const next = { runId: run.runId, revision: growthRevision };
      const action = subagentDetailGrowthAction(previousRef.current, next, userNavigatedRef.current);
      const first = previousRef.current === null;
      previousRef.current = next;
      if (action === "reset" || first) {
        // A helper opens at its latest message, like the main chat.
        userNavigatedRef.current = false;
        followGrowthRef.current = true;
        element.scrollTop = element.scrollHeight;
        setAwayFromLatest(false);
      } else if (action === "follow") {
        followGrowthRef.current = true;
        element.scrollTop = element.scrollHeight;
        setAwayFromLatest(false);
      } else {
        updateScrollPosition();
      }
      const frame = window.requestAnimationFrame(updateScrollPosition);
      return () => window.cancelAnimationFrame(frame);
    }, [growthRevision, run.runId, updateScrollPosition]);

    React.useEffect(() => {
      const element = scrollRef.current;
      if (!element || typeof ResizeObserver === "undefined") return;
      const observer = new ResizeObserver(() => {
        if (followGrowthRef.current && !userNavigatedRef.current) {
          element.scrollTop = element.scrollHeight;
          setAwayFromLatest(false);
          return;
        }
        updateScrollPosition();
      });
      observer.observe(element);
      if (element.firstElementChild) observer.observe(element.firstElementChild);
      return () => observer.disconnect();
    }, [updateScrollPosition]);

    const markUserNavigation = () => {
      userNavigatedRef.current = true;
      followGrowthRef.current = false;
    };

    const jumpToLatest = () => {
      const element = scrollRef.current;
      if (!element) return;
      element.scrollTo({
        top: element.scrollHeight,
        behavior: prefersReducedMotion() ? "auto" : "smooth",
      });
      userNavigatedRef.current = false;
      followGrowthRef.current = true;
      setAwayFromLatest(false);
    };

    // Opened details sit at the top of the conversation: bring them into view
    // and move focus there, so opening them visibly does something.
    React.useEffect(() => {
      if (!detailsOpen) return;
      const section = detailsRef.current;
      if (!section) return;
      section.scrollIntoView?.({ block: "nearest", behavior: prefersReducedMotion() ? "auto" : "smooth" });
      section.focus({ preventScroll: true });
    }, [detailsOpen]);

    const toggleDetails = () => {
      if (!detailsOpen) markUserNavigation();
      setDetailsOpen((open) => !open);
    };

    const column = expanded ? EXPANDED_COLUMN : "px-4";
    const frame = expanded ? EXPANDED_FRAME : undefined;

    return (
      <article
        className={cn("relative flex h-full min-h-0 flex-col", className)}
        data-subagent-helper-chat="true"
        data-subagent-helper-state={tone}
        data-subagent-helper-expanded={expanded ? "true" : undefined}
        aria-labelledby={headingId}
      >
        <header className={cn("shrink-0", frame)}>
          <div className={cn("flex min-w-0 items-start gap-2.5 pb-2 pt-3", column)}>
          <span
            aria-hidden="true"
            className={cn("mt-2 size-2 shrink-0 rounded-full", SUBAGENT_HELPER_TONE_DOT[tone])}
            data-subagent-helper-dot={tone}
          />
          <span className="min-w-0 flex-1">
            <h2
              ref={headingRef}
              id={headingId}
              tabIndex={-1}
              data-subagent-detail-heading="true"
              className="break-words rounded-sm text-strong font-medium text-primary outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
            >
              {run.label}
            </h2>
            <Text as="p" variant="small" color="secondary" className="mt-0.5">
              {role ? `${role} · ` : ""}
              {status} ·{" "}
              <span className="tabular-nums">{formatSubagentElapsed(run.startedAt, endedAt)}</span>
            </Text>
          </span>
          <Button
            variant="transparent"
            size="small"
            iconOnly
            aria-label="Technical details"
            aria-expanded={detailsOpen}
            aria-controls={detailsOpen ? detailsId : undefined}
            onClick={toggleDetails}
            className="shrink-0 motion-reduce:transition-none"
            data-subagent-helper-details-toggle="true"
          >
            <MoreHorizontal aria-hidden="true" />
          </Button>
          </div>
        </header>

        {waitingOnMain && onReturnToMain ? (
          <div className={cn("shrink-0", frame)}>
          <div className={cn("pb-2", column)}>
            <Callout
              color="warning"
              role="note"
              className="flex-row items-center justify-between gap-3 px-3 py-2 text-small"
              data-subagent-helper-main-waiting={waitingOnMain}
            >
              <Text as="p" variant="small" className="min-w-0 text-status-warning">
                {MAIN_CHAT_WAITING_TEXT[waitingOnMain]}
              </Text>
              <Button
                variant="transparent"
                size="small"
                onClick={onReturnToMain}
                className="shrink-0 motion-reduce:transition-none"
              >
                {waitingOnMain === "approval" ? "Go to approval" : "Answer question"}
              </Button>
            </Callout>
          </div>
          </div>
        ) : null}

        <div className="relative flex min-h-0 flex-1 flex-col">
          <div
            ref={scrollRef}
            onScroll={updateScrollPosition}
            onWheel={markUserNavigation}
            onPointerDownCapture={markUserNavigation}
            onKeyDown={markUserNavigation}
            className="min-h-0 flex-1 overflow-y-auto pb-6 pt-2"
            data-subagent-scroll-region="true"
          >
            <div className={cn("flex w-full flex-col gap-4", expanded ? EXPANDED_COLUMN : "mx-auto max-w-2xl px-4")}>
              {detailsOpen ? (
                <section
                  ref={detailsRef}
                  id={detailsId}
                  tabIndex={-1}
                  aria-label="Technical details"
                  className="rounded-card bg-well px-3 py-2.5 outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
                  data-subagent-helper-details="true"
                >
                  <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-small">
                    <dt className="text-tertiary">Context</dt>
                    <dd className="text-secondary">
                      {run.version === 2 && run.context === "fork"
                        ? "Started with this chat's context"
                        : "Started fresh"}
                    </dd>
                    {contextUsage ? (
                      <>
                        <dt className="text-tertiary">Context window</dt>
                        <dd
                          className={cn(
                            "tabular-nums text-secondary",
                            subagentContextIsApproachingLimit(contextUsage) && "text-support-warning",
                          )}
                          data-subagent-helper-context-usage="true"
                        >
                          {(() => {
                            const labels = subagentContextUsageLabels(contextUsage);
                            return `${labels.amount} (${labels.percent})`;
                          })()}
                        </dd>
                      </>
                    ) : null}
                    <dt className="text-tertiary">Turns</dt>
                    <dd className="tabular-nums text-secondary">{run.turns}</dd>
                    <dt className="text-tertiary">Tokens</dt>
                    <dd className="tabular-nums text-secondary">{run.tokens.toLocaleString()}</dd>
                    <dt className="text-tertiary">Model</dt>
                    <dd className="break-words text-secondary">{modelName}</dd>
                    {modelDisplay.selection ? (
                      <>
                        <dt className="text-tertiary">Model choice</dt>
                        <dd className="text-secondary">{modelDisplay.selection}</dd>
                      </>
                    ) : null}
                    <dt className="text-tertiary">Model ID</dt>
                    <dd className="flex min-w-0 items-center gap-1">
                      <span className="min-w-0 truncate font-mono text-secondary" title={modelDisplay.model}>
                        {modelDisplay.model}
                      </span>
                      <CopyButton text={modelDisplay.model} label="Copy model ID" className="shrink-0" />
                    </dd>
                    <dt className="text-tertiary">Run ID</dt>
                    <dd className="flex min-w-0 items-center gap-1">
                      <span className="min-w-0 truncate font-mono text-secondary">{run.runId}</span>
                      <CopyButton text={run.runId} label="Copy run ID" className="shrink-0" />
                    </dd>
                  </dl>
                </section>
              ) : null}

              {refreshError ? (
                <Callout role="note" data-subagent-helper-refresh-error="true">
                  <Text as="p" variant="small" color="secondary">
                    Couldn't load the latest steps. What's shown may be out of date.
                  </Text>
                  {onRetryRefresh ? (
                    <Button
                      variant="muted"
                      size="small"
                      onClick={onRetryRefresh}
                      className="mt-2 w-fit self-start motion-reduce:transition-none"
                    >
                      Try again
                    </Button>
                  ) : null}
                </Callout>
              ) : null}

              {transcript.trimmed ? (
                <Text
                  as="p"
                  variant="small"
                  color="tertiary"
                  className="text-center"
                  data-subagent-helper-trimmed="true"
                >
                  Earlier steps aren't shown to save space.
                </Text>
              ) : null}

              {blocks.map((block) =>
                block.kind === "task" ? (
                  <div key={block.key} data-subagent-helper-task="true">
                    <SafeMessageBubble imageScope={run.runId} role="user" content={block.text} />
                  </div>
                ) : (
                  <div
                    key={block.key}
                    className="flex min-w-0 flex-col gap-2"
                    data-subagent-helper-message="true"
                  >
                    <HelperMessage
                      runId={run.runId}
                      index={block.index}
                      entry={block.entry}
                      runState={run.state}
                    />
                  </div>
                ),
              )}

              {working ? (
                // The main chat's working line: the same mark and shimmer, which
                // Reduce Motion and an off-screen pane both hold still.
                <div
                  className="flex h-6 w-fit max-w-full items-center gap-2"
                  data-subagent-helper-working="true"
                >
                  <AidenActivityMark
                    mark={subagentActivityMark(run.state, run.role, run.activity)}
                    size={20}
                    className="shrink-0 text-primary"
                  />
                  <Text
                    variant="small"
                    color="secondary"
                    ref={pauseWhenUnseen}
                    className="agent-thinking-shimmer min-w-0 truncate"
                  >
                    {run.state === "running" ? "Working…" : "Starting…"}
                  </Text>
                </div>
              ) : null}

              {approval && expanded ? (
                <div data-subagent-helper-approval="full">
                  <ChatApprovalCard
                    pending={approval.prompt}
                    deciding={approval.deciding}
                    onDecide={approval.onDecide}
                    keyboardShortcuts
                  />
                </div>
              ) : approval ? (
                <Callout
                  color="warning"
                  className="flex-row items-center justify-between gap-3 px-3 py-2 text-small"
                  data-subagent-helper-approval="compact"
                >
                  <Text as="p" variant="small" className="min-w-0 text-status-warning">
                    {subagentHelperCompactApprovalText(approval.ahead ?? 0)}
                  </Text>
                  {onFocusMainApproval ? (
                    <Button
                      variant="transparent"
                      size="small"
                      onClick={onFocusMainApproval}
                      className="shrink-0 motion-reduce:transition-none"
                    >
                      {/* Queued behind others, the main chat shows someone else's request first. */}
                      {(approval.ahead ?? 0) > 0 ? "Go to main chat" : "Go to approval"}
                    </Button>
                  ) : null}
                </Callout>
              ) : null}

              {pendingEscalation && onAnswerEscalation ? (
                <SubagentEscalationCard
                  escalation={pendingEscalation}
                  onAnswer={onAnswerEscalation}
                />
              ) : null}

              {problem ? (
                <Callout
                  role="note"
                  color={problem.tone === "failed" ? "red" : undefined}
                  className="text-small"
                  data-subagent-helper-problem={problem.tone}
                >
                  <Text as="p" variant="small" color="secondary" className="break-words">
                    {problem.text}
                  </Text>
                  {onAskRetry ? (
                    <Button
                      variant="muted"
                      size="small"
                      onClick={() => onAskRetry(problem.retryText)}
                      className="mt-2 w-fit self-start motion-reduce:transition-none"
                    >
                      Ask the main chat to retry
                    </Button>
                  ) : null}
                </Callout>
              ) : null}

              {worktreeSummary ? (
                <section
                  aria-label="Isolated worktree"
                  data-subagent-worktree-card="true"
                  className="flex flex-col gap-2 rounded-card bg-well px-3 py-2.5 text-small"
                >
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <GitBranch aria-hidden="true" className="size-3.5 shrink-0 text-secondary" />
                    <span className="min-w-0 truncate font-mono text-small text-primary">
                      {worktreeSummary.branch}
                    </span>
                    <span className="shrink-0 rounded-full bg-control px-2 py-0.5 text-mini text-secondary">
                      {worktreeSummary.disposition === "retained_dirty"
                        ? "Uncommitted changes"
                        : worktreeSummary.disposition === "retained_commits"
                          ? "Committed changes"
                          : worktreeSummary.disposition === "discarded"
                            ? "Discarded"
                            : worktreeSummary.disposition === "cleaned"
                              ? "Cleaned up"
                              : "Active"}
                    </span>
                  </div>
                  {worktreeSummary.statLine ? (
                    <Text as="p" variant="small" color="secondary" className="text-mini tabular-nums">
                      {worktreeSummary.statLine}
                    </Text>
                  ) : null}
                  {worktreeSummary.changedFiles.length > 0 ? (
                    <ul className="m-0 list-none space-y-0.5 p-0 font-mono text-mini text-tertiary">
                      {worktreeSummary.changedFiles.slice(0, 8).map((filePath) => (
                        <li key={filePath} className="truncate">
                          {filePath}
                        </li>
                      ))}
                      {worktreeSummary.changedFileCount > 8 ? (
                        <li>+{worktreeSummary.changedFileCount - 8} more files</li>
                      ) : null}
                    </ul>
                  ) : null}
                  {canViewWorktreeDiff || canDiscardWorktree ? (
                    <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                      {canViewWorktreeDiff ? (
                        <Button
                          variant="muted"
                          size="small"
                          onClick={() => void toggleWorktreeDiff()}
                          className="motion-reduce:transition-none"
                          data-subagent-worktree-diff-toggle="true"
                        >
                          {diffOpen ? "Hide diff" : "View diff"}
                        </Button>
                      ) : null}
                      {canDiscardWorktree && !confirmDiscardOpen ? (
                        <Button
                          variant="muted"
                          size="small"
                          disabled={actionBusy !== null}
                          onClick={() => setConfirmDiscardOpen(true)}
                          className="motion-reduce:transition-none"
                          data-subagent-worktree-discard="true"
                        >
                          <Trash2 aria-hidden="true" className="size-3.5" />
                          Discard worktree
                        </Button>
                      ) : null}
                    </div>
                  ) : null}
                  {confirmDiscardOpen && canDiscardWorktree ? (
                    <div
                      className="flex flex-col gap-2 rounded-control bg-popover px-3 py-2"
                      data-subagent-worktree-discard-confirm="true"
                    >
                      <Text as="p" variant="small" color="secondary">
                        Discard this worktree and permanently delete its uncommitted changes?
                      </Text>
                      <div className="flex flex-wrap gap-1.5">
                        <Button
                          variant="muted"
                          size="small"
                          disabled={actionBusy === "discard"}
                          aria-busy={actionBusy === "discard" ? true : undefined}
                          onClick={() => void invokeDiscardWorktree()}
                          className="text-red motion-reduce:transition-none"
                          data-subagent-worktree-discard-confirm-action="true"
                        >
                          {actionBusy === "discard" ? "Discarding…" : "Confirm discard"}
                        </Button>
                        <Button
                          variant="transparent"
                          size="small"
                          disabled={actionBusy === "discard"}
                          onClick={() => setConfirmDiscardOpen(false)}
                          className="motion-reduce:transition-none"
                        >
                          Cancel
                        </Button>
                      </div>
                    </div>
                  ) : null}
                  {diffOpen ? (
                    <div className="rounded-control bg-popover p-2.5" data-subagent-worktree-diff="true">
                      {diffLoading ? (
                        <Text as="p" variant="small" color="tertiary" className="text-mini">
                          Loading diff…
                        </Text>
                      ) : diffError ? (
                        <Text as="p" variant="small" className="text-mini text-red">
                          {diffError}
                        </Text>
                      ) : diffData?.diff.trim() ? (
                        <pre className="m-0 max-h-60 overflow-auto whitespace-pre font-mono text-mini text-secondary">
                          {diffData.diff}
                        </pre>
                      ) : (
                        <Text as="p" variant="small" color="tertiary" className="text-mini">
                          No unstaged or committed diff lines to display.
                        </Text>
                      )}
                    </div>
                  ) : null}
                </section>
              ) : null}

              {run.finishedAt !== undefined && onAskRetry && (
                <Button variant="muted" size="small" className="w-fit" onClick={() =>
                  onAskRetry(`Follow up with ${run.label} (${run.runId}): `)}>
                  Follow up
                </Button>
              )}

              {stopError ? (
                <Callout color="red" role="note" data-subagent-control-error="true">
                  <Text as="p" variant="small" color="secondary">
                    Couldn't stop this helper. {stopError} Try again if it's still running.
                  </Text>
                </Callout>
              ) : null}

              {actionError ? (
                <Callout color="red" role="note" data-subagent-action-error="true">
                  <Text as="p" variant="small" color="secondary">
                    {actionError}
                  </Text>
                </Callout>
              ) : null}
            </div>
          </div>

          {awayFromLatest ? (
            <Button
              variant="glass"
              size="small"
              className="absolute bottom-3 right-3 motion-reduce:transition-none"
              onClick={jumpToLatest}
              data-subagent-jump-latest="true"
            >
              <ArrowDownToLine aria-hidden="true" className="size-3.5" />
              Jump to latest
            </Button>
          ) : null}
        </div>

        {canSteer ? (
          <div className={cn("shrink-0 border-t border-separator", frame)} data-subagent-steer-bar="true">
            <form
              onSubmit={(event) => void invokeSteer(event)}
              className={cn("flex min-w-0 items-center gap-2 py-2", column)}
            >
              <input
                type="text"
                value={steerText}
                onChange={(event) => setSteerText(event.target.value)}
                maxLength={MAX_SUBAGENT_MANAGEMENT_INSTRUCTION_CHARS}
                disabled={steerBusy}
                aria-label={`Steer ${run.label}`}
                placeholder={`Steer ${run.label}…`}
                data-subagent-steer-input="true"
                className="h-8 min-w-0 flex-1 rounded-control bg-control px-2.5 text-small text-primary placeholder:text-tertiary focus:outline-none"
              />
              <Button
                type="submit"
                variant="muted"
                size="small"
                disabled={steerBusy || steerText.trim().length === 0}
                aria-busy={steerBusy ? true : undefined}
                aria-label={`Send guidance to ${run.label}`}
                className="shrink-0 motion-reduce:transition-none"
                data-subagent-steer-submit="true"
              >
                <Send aria-hidden="true" className="size-3" />
                {steerBusy ? "Sending…" : "Steer"}
              </Button>
            </form>
          </div>
        ) : null}

        <footer className={cn("shrink-0 border-t border-separator", frame)} data-subagent-helper-bar="true">
          <div className={cn("flex min-w-0 flex-wrap items-center gap-2 py-2", column)}>
            <Text
              as="p"
              variant="small"
              color="secondary"
              className="min-w-0 flex-1 truncate"
              title={modelLine}
              data-subagent-helper-model="true"
            >
              {modelLine}
            </Text>
            {canDetach ? (
              <Button
                variant="muted"
                size="small"
                disabled={actionBusy !== null || stopPending}
                aria-busy={actionBusy === "detach" ? true : undefined}
                aria-label={`Detach ${run.label} to background`}
                onClick={() => void invokeDetach()}
                className="shrink-0 motion-reduce:transition-none"
                data-subagent-helper-detach="true"
              >
                <ArrowUpRight aria-hidden="true" className="size-3.5" />
                {actionBusy === "detach" ? "Detaching…" : "Detach to background"}
              </Button>
            ) : null}
            {canRetry ? (
              <Button
                variant="muted"
                size="small"
                disabled={actionBusy !== null}
                aria-busy={actionBusy === "retry" ? true : undefined}
                aria-label={`Run ${run.label} again`}
                onClick={() => void invokeRetry()}
                className="shrink-0 motion-reduce:transition-none"
                data-subagent-helper-retry="true"
              >
                <RotateCcw aria-hidden="true" className="size-3.5" />
                {actionBusy === "retry" ? "Starting…" : "Run again"}
              </Button>
            ) : null}
            {canStop ? (
              <Button
                variant="muted"
                size="small"
                disabled={stopPending}
                aria-label={stopPending ? `Stopping ${run.label}` : `${stopText} ${run.label}`}
                aria-busy={stopPending ? true : undefined}
                onClick={() => void invokeStop()}
                className="shrink-0 motion-reduce:transition-none"
              >
                <Square aria-hidden="true" className="size-3" />
                {stopPending ? "Stopping…" : stopText}
              </Button>
            ) : null}
            {!expanded && onExpand ? (
              <Button
                variant="transparent"
                size="small"
                onClick={(event) => onExpand(event.currentTarget)}
                className="shrink-0 motion-reduce:transition-none"
                data-subagent-helper-expand={run.runId}
              >
                <Maximize2 aria-hidden="true" className="size-3.5" />
                Expand
              </Button>
            ) : null}
            {expanded && onBack ? (
              // Esc also goes back; the hint says so, since this sits far from where Back usually is.
              <Tooltip content="Back to main chat (Esc)">
                <Button
                  variant="transparent"
                  size="small"
                  onClick={onBack}
                  aria-keyshortcuts="Escape"
                  className="shrink-0 motion-reduce:transition-none"
                  data-subagent-helper-back="true"
                >
                  <ArrowLeft aria-hidden="true" className="size-3.5" />
                  Back to main chat
                </Button>
              </Tooltip>
            ) : null}
            {!expanded && onClose ? (
              <Button
                variant="transparent"
                size="small"
                onClick={onClose}
                className="shrink-0 motion-reduce:transition-none"
                data-subagent-helper-close="true"
              >
                <X aria-hidden="true" className="size-3.5" />
                Close
              </Button>
            ) : null}
          </div>
        </footer>
      </article>
    );
}
