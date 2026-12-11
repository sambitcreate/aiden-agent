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
  assistantPresentationRows,
  liveAssistantPresentationRows,
} from "../lib/assistant-message-presentation";
import {
  deriveTurnOutcomes,
  resolveWorkingBubblePhase,
  type WorkingBubblePhase,
} from "../lib/turn-outcomes";
import { latestActiveAgentStep, type GenerationTimeline } from "../shared/generation-timeline";
import type { AgentActivity } from "../lib/agent-activity";
import type { Attachment } from "../lib/types";
import type { MessageImageActions } from "./message-attachments";
import type { MessageForkAction } from "./fork-message-button";
import type { ReadAloudActionProps } from "./read-aloud-button";
import type { SubagentMessageReferenceV1, SubagentRunSnapshot } from "../shared/subagent-runs";

export interface ExtractedFinalAnswer {
  /** Only the final synthesized prose after the last tool/thinking work, or full prose when none. */
  finalContent: string;
  /** Offset into `content` where `finalContent` starts (used for streaming reveal alignment). */
  startOffset: number;
  /** Intermediate pre-tool narration segments hidden from the bubble and preserved in Work Trace. */
  suppressedNarration: string[];
  /** True when the model is still executing tools/thinking before final prose begins. */
  workingBeforeFinalAnswer: boolean;
}

const EMPTY_STRINGS: readonly string[] = [];

function hasNonWhitespace(text: string | null | undefined): boolean {
  return Boolean(text && /\S/u.test(text));
}

const settledExtractCache = new WeakMap<
  GenerationTimeline,
  { content: string; result: ExtractedFinalAnswer }
>();

const streamingExtractCache = new WeakMap<
  GenerationTimeline,
  {
    activeWork: boolean;
    hasTailTextRow: boolean;
    startOffset: number;
    suppressedNarration: string[];
    prefixSnapshot: string;
  }
>();

/**
 * Separates final synthesized answer text from pre-tool filler ("Let me check
 * composer.tsx…"). Pure and deterministic: uses timeline contentOffsets so the
 * answer bubble stays clean while preserving intermediate notes in Work Trace.
 * On a settled turn that emitted text only before a trailing tool call, falls
 * back to showing that last text segment so prose is never silently lost.
 *
 * Uses WeakMap caching keyed on `timeline` so revisited cards and 60Hz final
 * answer streaming run in O(1) without re-running presentation row builders.
 */
export function extractFinalAnswer(
  content: string,
  timeline: GenerationTimeline | null | undefined,
  _reasoning = "",
  streaming = false,
): ExtractedFinalAnswer {
  if (!timeline?.steps.length) {
    return {
      finalContent: content,
      startOffset: 0,
      suppressedNarration: EMPTY_STRINGS as string[],
      workingBeforeFinalAnswer: streaming && !hasNonWhitespace(content),
    };
  }

  if (!streaming) {
    const cached = settledExtractCache.get(timeline);
    if (cached && cached.content === content) return cached.result;
  } else {
    const cached = streamingExtractCache.get(timeline);
    if (
      cached &&
      !cached.activeWork &&
      cached.hasTailTextRow &&
      content.length >= cached.startOffset &&
      content.startsWith(cached.prefixSnapshot)
    ) {
      const tail = content.slice(cached.startOffset);
      const leadingTrim = tail.length - tail.trimStart().length;
      const startOffset = cached.startOffset + leadingTrim;
      const finalContent = leadingTrim > 0 ? tail.slice(leadingTrim) : tail;
      if (hasNonWhitespace(finalContent)) {
        return {
          finalContent,
          startOffset,
          suppressedNarration: cached.suppressedNarration,
          workingBeforeFinalAnswer: false,
        };
      }
    }
  }

  const rows = streaming
    ? liveAssistantPresentationRows(content, timeline, "")
    : assistantPresentationRows(content, timeline, "");

  const activeWork = streaming && Boolean(latestActiveAgentStep(timeline));

  let result: ExtractedFinalAnswer;
  if (!rows || rows.length === 0) {
    result = {
      finalContent: activeWork ? "" : content,
      startOffset: 0,
      suppressedNarration: EMPTY_STRINGS as string[],
      workingBeforeFinalAnswer: activeWork || (streaming && !hasNonWhitespace(content)),
    };
  } else {
    const textRows = rows.filter(
      (row): row is Extract<(typeof rows)[number], { kind: "text" }> => row.kind === "text",
    );
    const lastRow = rows[rows.length - 1];

    if (streaming && (activeWork || lastRow?.kind !== "text")) {
      result = {
        finalContent: "",
        startOffset: content.length,
        suppressedNarration: textRows.map((row) => row.content),
        workingBeforeFinalAnswer: true,
      };
    } else if (textRows.length === 0) {
      result = {
        finalContent: "",
        startOffset: 0,
        suppressedNarration: EMPTY_STRINGS as string[],
        workingBeforeFinalAnswer: streaming,
      };
    } else {
      const lastText = textRows[textRows.length - 1]!;
      const suppressedNarration =
        textRows.length > 1
          ? textRows.slice(0, -1).map((row) => row.content)
          : (EMPTY_STRINGS as string[]);
      result = {
        finalContent: lastText.content,
        startOffset: lastText.startOffset,
        suppressedNarration,
        workingBeforeFinalAnswer: false,
      };
      if (streaming && !activeWork && lastRow?.kind === "text") {
        streamingExtractCache.set(timeline, {
          activeWork: false,
          hasTailTextRow: true,
          startOffset: lastText.startOffset,
          suppressedNarration,
          prefixSnapshot: content.slice(0, lastText.startOffset),
        });
      }
    }
  }

  if (!streaming) {
    settledExtractCache.set(timeline, { content, result });
  }
  return result;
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
        "no-squircle group/working inline-flex max-w-full items-center gap-2.5 rounded-dialog bg-popover px-3.5 py-2.5 text-left shadow-popover outline-none transition-[background-color,opacity] duration-(--motion-fast-duration) ease-standard motion-reduce:transition-none",
        inspectable && "hover:bg-list-hover",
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
 * Isolated vertical scroll + fade wrapper so `setFade` on mount or scroll-edge
 * flips only re-renders the lightweight gradient/button overlay, leaving
 * `AssistantBubble`, `Markdown`, `OutcomeShelf`, and `MessageActions` untouched.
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

  if (variant === "prose") {
    return (
      <div
        data-assistant-bubble=""
        className="ai-message-bubble relative flex max-h-full min-h-0 max-w-[min(100%,88%)] flex-col rounded-dialog bg-popover shadow-popover"
      >
        <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden rounded-dialog [contain:paint]">
          <div
            ref={verticalScroll.scrollRef}
            data-bubble-scroll=""
            onScroll={verticalScroll.onScroll}
            className="min-h-0 flex-1 select-text overflow-y-auto overscroll-y-contain bg-popover px-4 py-3 [contain:layout_style]"
          >
            <div ref={verticalScroll.contentRef} className="min-w-0">
              {children}
            </div>
          </div>
          {verticalScroll.fade.top ? (
            <div
              aria-hidden="true"
              data-bubble-scroll-fade="top"
              className="pointer-events-none absolute inset-x-0 top-0 h-8 bg-gradient-to-b from-popover via-popover/85 to-transparent"
            />
          ) : null}
          {verticalScroll.fade.bottom ? (
            <div
              data-bubble-scroll-fade="bottom"
              className="pointer-events-none absolute inset-x-0 bottom-0 flex h-12 items-end justify-center bg-gradient-to-t from-popover via-popover/90 to-transparent pb-2"
            >
              <button
                type="button"
                data-bubble-more=""
                onClick={() => verticalScroll.scrollPage(1)}
                className="no-squircle pointer-events-auto inline-flex items-center gap-1 rounded-pill bg-control px-2.5 py-0.5 text-mini font-medium text-secondary shadow-control outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover hover:text-primary motion-reduce:transition-none"
              >
                <span>More below</span>
                <ChevronDown aria-hidden="true" className="size-3" />
              </button>
            </div>
          ) : null}
        </div>
      </div>
    );
  }

  return (
    <div className="relative flex min-h-0 w-full flex-1 flex-col">
      <div
        ref={verticalScroll.scrollRef}
        data-bubble-scroll=""
        onScroll={verticalScroll.onScroll}
        className="self-stretch -mx-3 -mt-2 flex min-h-0 flex-1 flex-col items-start overflow-y-auto overscroll-y-contain px-3 pb-4 pt-2 [contain:layout_style] sm:-mx-4 sm:px-4"
      >
        <div
          ref={verticalScroll.contentRef}
          className="flex w-full min-w-0 flex-col items-start gap-2.5"
        >
          {children}
        </div>
      </div>
      {verticalScroll.fade.top ? (
        <div
          aria-hidden="true"
          data-bubble-scroll-fade="top"
          className="pointer-events-none absolute inset-x-0 top-0 h-7 bg-gradient-to-b from-background via-background/80 to-transparent"
        />
      ) : null}
      {verticalScroll.fade.bottom ? (
        <div
          data-bubble-scroll-fade="bottom"
          className="pointer-events-none absolute inset-x-0 bottom-0 flex h-11 items-end justify-center bg-gradient-to-t from-background via-background/90 to-transparent pb-1.5"
        >
          <button
            type="button"
            data-bubble-more=""
            onClick={() => verticalScroll.scrollPage(1)}
            className="no-squircle pointer-events-auto inline-flex items-center gap-1 rounded-pill bg-popover px-2.5 py-0.5 text-mini font-medium text-secondary shadow-control outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover hover:text-primary motion-reduce:transition-none"
          >
            <span>More below</span>
            <ChevronDown aria-hidden="true" className="size-3" />
          </button>
        </div>
      ) : null}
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

  const hasTraceableWork =
    Boolean(timeline?.steps.length) ||
    hasNonWhitespace(reasoning) ||
    extracted.suppressedNarration.length > 0;

  const openTrace = React.useCallback(() => setTraceOpen(true), [setTraceOpen]);

  const displayContent = extracted.finalContent;
  const hasExtraContent = Boolean(extraContent);
  const singleProseCardScroll = Boolean(
    !workingPhase && scrollableBody && displayContent && !hasExtraContent,
  );
  const combinedScroll = Boolean(!workingPhase && scrollableBody && hasExtraContent);

  // Prose-less turns (image-only, diff-only, stopped-before-prose) never mount
  // StreamingMarkdownReveal, so fire stream handoff completion explicitly once done.
  React.useEffect(() => {
    if (streaming && streamComplete && !displayContent) {
      onStreamHandoffComplete?.();
    }
  }, [displayContent, onStreamHandoffComplete, streamComplete, streaming]);

  // While tools or thinking are running before final prose arrives, render the
  // single calm working bubble (click opens live Work Trace). Live streaming
  // visuals or image placeholders render right beneath it inside the card.
  if (workingPhase) {
    const retry = Boolean(workingPhase.canRetryNow && onRetryUsageLimit);
    return (
      <div
        data-live-item=""
        className={cn(
          "flex min-w-0 flex-col items-start gap-2",
          scrollableBody && "min-h-0 max-h-full flex-1",
        )}
        data-assistant-bubble-state="working"
      >
        <span className="sr-only" role="status" aria-live="polite">
          {workingPhase.label}
        </span>
        <div className="flex w-full shrink-0 items-center gap-1.5">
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
          {retry ? (
            <Button variant="transparent" size="small" onClick={onRetryUsageLimit}>
              Retry now
            </Button>
          ) : null}
        </div>
        {extraContent ? (
          <div
            data-bubble-scroll={scrollableBody ? "" : undefined}
            className={cn(
              "min-w-0",
              scrollableBody
                ? "self-stretch -mx-3 min-h-0 flex-1 overflow-y-auto px-3 pb-4 pt-1 sm:-mx-4 sm:px-4"
                : "w-full",
            )}
          >
            {extraContent}
          </div>
        ) : null}
        {outcomes.length > 0 ? (
          <div className="w-full min-w-0 shrink-0">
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
      </div>
    );
  }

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

  const proseBubble = displayContent ? (
    <div
      data-assistant-bubble=""
      className="ai-message-bubble max-w-[min(100%,88%)] shrink-0 select-text rounded-dialog bg-popover px-4 py-3 shadow-popover"
    >
      {markdownBody}
    </div>
  ) : null;

  return (
    <RichLinkBudget limit={MAX_RICH_LINKS_PER_MESSAGE}>
      <div
        data-live-item=""
        className={cn(
          "group/reply flex min-w-0 flex-col items-start gap-1.5",
          scrollableBody && "min-h-0 max-h-full flex-1",
        )}
        data-assistant-bubble-state="answer"
      >
        {singleProseCardScroll ? (
          <VerticalScrollFadeViewport variant="prose" resetKey={`prose:${Boolean(displayContent)}`}>
            {markdownBody}
          </VerticalScrollFadeViewport>
        ) : combinedScroll ? (
          <VerticalScrollFadeViewport
            variant="mixed"
            resetKey={`mixed:${Boolean(displayContent)}:${hasExtraContent}`}
          >
            {proseBubble}
            <div className="w-full min-w-0 shrink-0">{extraContent}</div>
          </VerticalScrollFadeViewport>
        ) : proseBubble || extraContent ? (
          <>
            {proseBubble}
            {extraContent ? <div className="w-full min-w-0 shrink-0">{extraContent}</div> : null}
          </>
        ) : null}

        {outcomes.length > 0 ? (
          <div className={cn("w-full min-w-0 shrink-0", combinedScroll && "-mt-2")}>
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

        {showActions || hasTraceableWork ? (
          <div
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
