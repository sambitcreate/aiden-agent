import * as React from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { AidenActivityMark } from "./aiden-activity-mark";
import { Markdown } from "./markdown";
import { StreamingMarkdownReveal } from "./streaming-markdown-reveal";
import { MessageActions } from "./message-actions";
import { OutcomeShelf } from "./outcome-shelf";
import { TurnWorkTracePopover } from "./turn-work-trace-popover";
import { MAX_RICH_LINKS_PER_MESSAGE } from "../lib/rich-link";
import { RichLinkBudget } from "./rich-link";
import { Button, Callout, ErrorBoundary, Text } from "./ui-core";
import { cn } from "../lib/ui-utils";
import { useVerticalScrollFade } from "../lib/use-vertical-scroll-fade";
import {
  deriveTurnOutcomes,
  extractFinalAnswer,
  resolveWorkingBubblePhase,
  type ExtractedFinalAnswer,
  type WorkingBubblePhase,
} from "../lib/turn-outcomes";
import { latestActiveAgentStep, type GenerationTimeline } from "../shared/generation-timeline";
import type { AgentActivity } from "../lib/agent-activity";
import type { Attachment } from "../lib/types";
import type { MessageImageActions } from "./message-attachments";
import type { MessageForkAction } from "./fork-message-button";
import type { ReadAloudActionProps } from "./read-aloud-button";
import type { SubagentMessageReferenceV1, SubagentRunSnapshot } from "../shared/subagent-runs";

export { extractFinalAnswer, type ExtractedFinalAnswer };

function hasNonWhitespace(text: string | null | undefined): boolean {
  return Boolean(text && /\S/u.test(text));
}

function shouldShowPostProseStatus(
  activity: AgentActivity | null | undefined,
  timeline: GenerationTimeline | null | undefined,
): boolean {
  if (
    activity?.phase === "stopping" ||
    activity?.phase === "limited" ||
    activity?.phase === "retrying" ||
    activity?.phase === "waiting"
  ) {
    return true;
  }
  return Boolean(latestActiveAgentStep(timeline ?? null));
}

export interface WorkingBubbleProps extends Omit<
  React.ButtonHTMLAttributes<HTMLButtonElement>,
  "children"
> {
  phase: WorkingBubblePhase;
  inspectable?: boolean;
  ref?: React.Ref<HTMLButtonElement>;
}

/**
 * Single calm AI working bubble shown while Aiden is thinking or running tools.
 * Renders a bare `<button>` forwarding all Radix `PopoverTrigger asChild` props
 * (`aria-haspopup`, `aria-expanded`, `aria-controls`, `data-state`, `ref`).
 */
export function WorkingBubble({
  phase,
  inspectable = true,
  className,
  disabled,
  ref,
  ...rest
}: WorkingBubbleProps) {
  const isWarning = phase.tone === "warning";
  return (
    <button
      ref={ref}
      type="button"
      data-working-bubble=""
      disabled={disabled ?? !inspectable}
      aria-label={inspectable ? `${phase.label}. Open work trace.` : phase.label}
      className={cn(
        "no-squircle group/working inline-flex max-w-full items-center gap-2.5 rounded-dialog px-3.5 py-2.5 text-left shadow-popover outline-none transition-[background-color,opacity] duration-(--motion-fast-duration) ease-standard motion-reduce:transition-none",
        inspectable ? "surface-popover-interactive" : "bg-popover",
        className,
      )}
      {...rest}
    >
      <AidenActivityMark
        mark={phase.mark}
        size={18}
        active={!isWarning}
        className="shrink-0 text-primary"
      />
      <span
        className={cn(
          "min-w-0 truncate text-small-strong font-medium",
          isWarning
            ? "rounded-menu bg-status-warning-surface px-2 py-0.5 text-status-warning"
            : "text-secondary",
        )}
      >
        {phase.label}
      </span>
      {phase.counter ? (
        <span className="shrink-0 font-mono text-mini tabular-nums text-tertiary">
          {phase.counter}
        </span>
      ) : null}
      {inspectable ? (
        <ChevronRight
          aria-hidden="true"
          className="size-3.5 shrink-0 text-tertiary opacity-0 transition-opacity duration-(--motion-fast-duration) group-hover/working:opacity-100 group-focus-visible/working:opacity-100 group-data-[state=open]/working:opacity-100 motion-reduce:transition-none"
        />
      ) : null}
    </button>
  );
}

/**
 * Isolated vertical scroll + fade wrapper with ONE stable DOM structure across
 * `prose` and `mixed` modes so adding live visuals/iframes mid-turn never
 * remounts Markdown, `TranscriptImage` consent, HTML iframes, `AidenUiBlock`
 * state, or resets `scrollTop`.
 */
const VerticalScrollFadeViewport = React.memo(function VerticalScrollFadeViewport({
  variant,
  resetKey,
  children,
}: {
  variant: "prose" | "mixed";
  resetKey: string;
  children: React.ReactNode;
}) {
  const verticalScroll = useVerticalScrollFade(true, resetKey);
  const isProse = variant === "prose";

  return (
    <div
      data-assistant-bubble={isProse ? "" : undefined}
      className={cn(
        "relative flex min-h-0 flex-1 flex-col",
        isProse
          ? "ai-message-bubble max-h-full max-w-[min(100%,88%)] rounded-dialog bg-popover shadow-popover"
          : "w-full",
      )}
    >
      <div
        className={cn(
          "relative flex min-h-0 flex-1 flex-col",
          isProse && "overflow-hidden rounded-dialog [contain:paint]",
        )}
      >
        <div
          ref={verticalScroll.scrollRef}
          data-bubble-scroll=""
          onScroll={verticalScroll.onScroll}
          className={cn(
            "min-h-0 flex-1 overflow-y-auto overscroll-y-contain [contain:layout_style]",
            isProse
              ? "select-text bg-popover px-4 py-3"
              : "self-stretch -mx-3 -mt-2 flex flex-col items-start px-3 pb-4 pt-2 sm:-mx-4 sm:px-4",
          )}
        >
          <div
            ref={verticalScroll.contentRef}
            className={cn("min-w-0", !isProse && "flex w-full flex-col items-start gap-2.5")}
          >
            {children}
          </div>
        </div>
        {verticalScroll.fade.top ? (
          <div
            aria-hidden="true"
            data-bubble-scroll-fade="top"
            className={cn(
              "pointer-events-none absolute inset-x-0 top-0 bg-gradient-to-b to-transparent",
              isProse ? "h-8 from-popover via-popover/85" : "h-7 from-background via-background/80",
            )}
          />
        ) : null}
        {verticalScroll.fade.bottom ? (
          <div
            data-bubble-scroll-fade="bottom"
            data-chat-find-skip=""
            className={cn(
              "pointer-events-none absolute inset-x-0 bottom-0 flex items-end justify-center bg-gradient-to-t to-transparent",
              isProse
                ? "h-12 from-popover via-popover/90 pb-2"
                : "h-11 from-background via-background/90 pb-1.5",
            )}
          >
            <button
              type="button"
              data-bubble-more=""
              onClick={() => verticalScroll.scrollPage(1)}
              className="surface-popover-interactive pointer-events-auto inline-flex items-center gap-1 rounded-button px-2.5 py-0.5 text-mini font-medium text-secondary shadow-control outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:text-primary motion-reduce:transition-none"
            >
              <span>More below</span>
              <ChevronDown aria-hidden="true" className="size-3" />
            </button>
          </div>
        ) : null}
      </div>
    </div>
  );
});

export interface AssistantBubbleProps {
  imageScope?: string;
  content: string;
  replayedTextLength?: number;
  timeline?: GenerationTimeline | null;
  reasoning?: string | null;
  attachments?: readonly Attachment[];
  subagents?: readonly SubagentRunSnapshot[];
  subagentReference?: SubagentMessageReferenceV1 | null;
  streaming?: boolean;
  streamComplete?: boolean;
  onStreamHandoffComplete?: () => void;
  agentActivity?: AgentActivity | null;
  onRetryUsageLimit?: () => void;
  imageActions?: MessageImageActions;
  onOpenSubagent?: (runId: string, trigger: HTMLButtonElement) => void;
  onOpenRecording?: (recordingId: string) => void;
  readAloud?: ReadAloudActionProps;
  footer?: React.ReactNode;
  fork?: MessageForkAction;
  /** Inside the Magnetic Turn Deck, constrain bubble body to scroll internally on long replies. */
  scrollableBody?: boolean;
  /** Compact floating surfaces tighten outcome shelf card width. */
  compact?: boolean;
  /** Extra inline nodes (e.g. a single hero interactive visual or questionnaire recap). */
  extraContent?: React.ReactNode;
  /** Optional lifted Work Trace open state so live-to-settled handoff keeps it open. */
  traceOpen?: boolean;
  onTraceOpenChange?: (open: boolean) => void;
  /** Optional lifted OutcomeShelf expanded state so live-to-settled handoff preserves expansion. */
  shelfExpanded?: boolean;
  onShelfExpandedChange?: (expanded: boolean) => void;
}

/**
 * Calm left-aligned AI bubble + minimized-by-default expandable horizontal
 * outcome shelf + opt-in Work Trace popover.
 */
export const AssistantBubble = React.memo(function AssistantBubble({
  imageScope,
  content,
  replayedTextLength = 0,
  timeline,
  reasoning,
  attachments,
  subagents,
  subagentReference,
  streaming = false,
  streamComplete = false,
  onStreamHandoffComplete,
  agentActivity,
  onRetryUsageLimit,
  imageActions,
  onOpenSubagent,
  onOpenRecording,
  readAloud,
  footer,
  fork,
  scrollableBody = false,
  compact = false,
  extraContent,
  traceOpen: controlledTraceOpen,
  onTraceOpenChange,
  shelfExpanded,
  onShelfExpandedChange,
}: AssistantBubbleProps) {
  const [uncontrolledTraceOpen, setUncontrolledTraceOpen] = React.useState(false);
  const traceOpen = controlledTraceOpen ?? uncontrolledTraceOpen;
  const setTraceOpen = React.useCallback(
    (next: boolean) => {
      if (onTraceOpenChange) {
        onTraceOpenChange(next);
      } else {
        setUncontrolledTraceOpen(next);
      }
    },
    [onTraceOpenChange],
  );
  const [revealed, setRevealed] = React.useState(Boolean(streaming));
  if (streaming && !revealed) setRevealed(true);

  const isActivelyStreaming = Boolean(streaming && !streamComplete);
  const extracted = React.useMemo(
    () => extractFinalAnswer(content, timeline, reasoning ?? "", isActivelyStreaming),
    [content, isActivelyStreaming, reasoning, timeline],
  );

  const outcomes = React.useMemo(
    () =>
      deriveTurnOutcomes({
        timeline,
        attachments,
        subagents,
        subagentReference,
      }),
    [attachments, subagentReference, subagents, timeline],
  );

  const workingPhase = React.useMemo(
    () =>
      isActivelyStreaming && extracted.workingBeforeFinalAnswer
        ? resolveWorkingBubblePhase(agentActivity, timeline)
        : null,
    [agentActivity, extracted.workingBeforeFinalAnswer, isActivelyStreaming, timeline],
  );

  const postProseStatusPhase = React.useMemo(
    () =>
      isActivelyStreaming &&
      !extracted.workingBeforeFinalAnswer &&
      shouldShowPostProseStatus(agentActivity, timeline)
        ? resolveWorkingBubblePhase(agentActivity, timeline)
        : null,
    [agentActivity, extracted.workingBeforeFinalAnswer, isActivelyStreaming, timeline],
  );

  const activeStatusPhase = workingPhase ?? postProseStatusPhase;

  const hasTraceableWork =
    Boolean(timeline?.steps.length) ||
    hasNonWhitespace(reasoning) ||
    extracted.suppressedNarration.length > 0;

  const openTrace = React.useCallback(() => setTraceOpen(true), [setTraceOpen]);

  const displayContent = extracted.finalContent;
  const hasExtraContent = Boolean(extraContent);
  const viewportVariant: "prose" | "mixed" = hasExtraContent ? "mixed" : "prose";
  const hasViewportContent = Boolean(displayContent || hasExtraContent);
  const combinedScroll = Boolean(scrollableBody && hasExtraContent);

  // Prose-less turns (image-only, diff-only, stopped-before-prose) never mount
  // StreamingMarkdownReveal, so fire stream handoff completion explicitly once done.
  React.useEffect(() => {
    if (streaming && streamComplete && !displayContent) {
      onStreamHandoffComplete?.();
    }
  }, [displayContent, onStreamHandoffComplete, streamComplete, streaming]);

  const adjustedReplayed = Math.max(0, replayedTextLength - extracted.startOffset);
  const showActions = Boolean(displayContent || footer || (!streaming && fork) || readAloud);

  const markdownBody = displayContent ? (
    <ErrorBoundary
      fallback={<BubbleFallback content={displayContent} />}
      resetKey={isActivelyStreaming ? (timeline?.generationId ?? "streaming") : displayContent}
    >
      <div className="min-w-0">
        {revealed ? (
          <StreamingMarkdownReveal
            imageScope={imageScope}
            content={displayContent}
            replayedTextLength={adjustedReplayed}
            complete={streaming ? Boolean(streamComplete) : true}
            closed={false}
            onHandoffComplete={streamComplete ? onStreamHandoffComplete : undefined}
            richLinks
          />
        ) : (
          <Markdown content={displayContent} richLinks imageScope={imageScope} />
        )}
      </div>
    </ErrorBoundary>
  ) : null;

  const showBubbleShellOnProse = !scrollableBody || viewportVariant === "mixed";
  const proseNode = displayContent ? (
    <div
      key="prose"
      data-assistant-bubble={showBubbleShellOnProse ? "" : undefined}
      className={
        showBubbleShellOnProse
          ? "ai-message-bubble max-w-[min(100%,88%)] shrink-0 select-text rounded-dialog bg-popover px-4 py-3 shadow-popover"
          : "min-w-0"
      }
    >
      {markdownBody}
    </div>
  ) : null;

  const extraNode = hasExtraContent ? (
    <div key="extra" className="w-full min-w-0 shrink-0">
      {extraContent}
    </div>
  ) : null;

  const retryActive = Boolean(activeStatusPhase?.canRetryNow && onRetryUsageLimit);

  return (
    <RichLinkBudget limit={MAX_RICH_LINKS_PER_MESSAGE}>
      <div
        data-live-item=""
        className={cn(
          "group/reply flex min-w-0 flex-col items-start",
          workingPhase ? "gap-2" : "gap-1.5",
          scrollableBody && "min-h-0 max-h-full flex-1",
        )}
        data-assistant-bubble-state={workingPhase ? "working" : "answer"}
      >
        {workingPhase ? (
          <div
            key="status"
            data-chat-find-skip=""
            className="flex w-full shrink-0 items-center gap-1.5"
          >
            <span className="sr-only" role="status" aria-live="polite">
              {workingPhase.label}
            </span>
            <div className="min-w-0 max-w-[85%]">
              <TurnWorkTracePopover
                open={traceOpen}
                onOpenChange={setTraceOpen}
                timeline={timeline}
                reasoning={reasoning}
                suppressedNarration={extracted.suppressedNarration}
                streaming
                align="start"
                trigger={<WorkingBubble phase={workingPhase} inspectable />}
              />
            </div>
            {retryActive ? (
              <Button variant="transparent" size="small" onClick={onRetryUsageLimit}>
                Retry now
              </Button>
            ) : null}
          </div>
        ) : null}

        {hasViewportContent ? (
          scrollableBody ? (
            <VerticalScrollFadeViewport
              key="viewport"
              variant={viewportVariant}
              resetKey={`${viewportVariant}:${Boolean(displayContent)}:${hasExtraContent}`}
            >
              {proseNode}
              {extraNode}
            </VerticalScrollFadeViewport>
          ) : (
            <React.Fragment key="viewport">
              {proseNode}
              {extraNode}
            </React.Fragment>
          )
        ) : null}

        {postProseStatusPhase ? (
          <div
            key="post-prose-status"
            data-chat-find-skip=""
            className="flex w-full shrink-0 items-center gap-1.5"
          >
            <span className="sr-only" role="status" aria-live="polite">
              {postProseStatusPhase.label}
            </span>
            <div className="min-w-0 max-w-[85%]">
              <TurnWorkTracePopover
                open={traceOpen}
                onOpenChange={setTraceOpen}
                timeline={timeline}
                reasoning={reasoning}
                suppressedNarration={extracted.suppressedNarration}
                streaming
                align="start"
                trigger={<WorkingBubble phase={postProseStatusPhase} inspectable />}
              />
            </div>
            {retryActive ? (
              <Button variant="transparent" size="small" onClick={onRetryUsageLimit}>
                Retry now
              </Button>
            ) : null}
          </div>
        ) : null}

        {outcomes.length > 0 ? (
          <div
            key="outcomes"
            data-chat-find-skip=""
            className={cn("w-full min-w-0 shrink-0", combinedScroll && !workingPhase && "-mt-2")}
          >
            <OutcomeShelf
              outcomes={outcomes}
              timeline={timeline}
              imageActions={imageActions}
              onOpenSubagent={onOpenSubagent}
              onOpenRecording={onOpenRecording}
              onInspectWork={hasTraceableWork ? openTrace : undefined}
              compact={compact}
              expanded={shelfExpanded}
              onExpandedChange={onShelfExpandedChange}
            />
          </div>
        ) : null}

        {!workingPhase && (showActions || hasTraceableWork) ? (
          <div
            key="actions"
            data-chat-find-skip=""
            className={cn("w-full shrink-0", combinedScroll && outcomes.length === 0 && "-mt-2")}
          >
            {showActions ? (
              <MessageActions
                copyText={displayContent}
                readAloud={readAloud}
                hidden={isActivelyStreaming && !traceOpen}
                footer={footer}
                fork={streaming ? undefined : fork}
                extraActions={
                  hasTraceableWork ? (
                    <TurnWorkTracePopover
                      open={traceOpen}
                      onOpenChange={setTraceOpen}
                      timeline={timeline}
                      reasoning={reasoning}
                      suppressedNarration={extracted.suppressedNarration}
                      streaming={isActivelyStreaming}
                      align="start"
                      trigger={
                        <Button
                          variant="transparent"
                          size="small"
                          data-inspect-work-trigger=""
                          className={cn(
                            "min-h-6 shrink-0 px-2 text-mini text-tertiary transition-opacity duration-(--motion-fast-duration) hover:text-primary motion-reduce:transition-none",
                            isActivelyStreaming && !traceOpen
                              ? "pointer-events-none opacity-0"
                              : "opacity-0 group-hover/reply:opacity-100 group-focus-within/reply:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100",
                          )}
                        >
                          Inspect work
                        </Button>
                      }
                    />
                  ) : undefined
                }
              />
            ) : hasTraceableWork ? (
              <TurnWorkTracePopover
                open={traceOpen}
                onOpenChange={setTraceOpen}
                timeline={timeline}
                reasoning={reasoning}
                suppressedNarration={extracted.suppressedNarration}
                streaming={isActivelyStreaming}
                align="start"
                trigger={
                  <Button
                    variant="transparent"
                    size="small"
                    data-inspect-work-trigger=""
                    className={cn(
                      "min-h-6 shrink-0 px-2 text-mini text-tertiary transition-opacity duration-(--motion-fast-duration) hover:text-primary motion-reduce:transition-none",
                      isActivelyStreaming && !traceOpen
                        ? "pointer-events-none opacity-0"
                        : "opacity-0 group-hover/reply:opacity-100 group-focus-within/reply:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100",
                    )}
                  >
                    Inspect work
                  </Button>
                }
              />
            ) : null}
          </div>
        ) : null}
      </div>
    </RichLinkBudget>
  );
});

function BubbleFallback({ content }: { content: string }) {
  return (
    <Callout color="red">
      <Text variant="small-strong" color="red">
        This message could not be formatted
      </Text>
      <Text
        variant="small"
        color="secondary"
        className="mt-0.5 block select-text whitespace-pre-wrap"
      >
        {content}
      </Text>
    </Callout>
  );
}
