import * as React from "react";
import { Popover as PopoverPrimitive } from "radix-ui";
import { Check, Copy, FileCode2, GitCompareArrows, X } from "lucide-react";
import {
  formatReviewCommentsForPrompt,
  reviewCommentFileName,
  type ReviewCommentContext,
} from "../lib/review-comment-context";
import { returnFocus } from "../lib/focus-return";
import { cn } from "../lib/ui-utils";
import { Badge, Button, Text } from "./ui-core";
import { Popover, PopoverContent } from "./ui-overlays";
import { toast } from "./ui-toast";

/** Hover preview timing: rest before opening and grace before closing. */
export const REVIEW_COMMENT_POPOVER_OPEN_DELAY_MS = 250;
export const REVIEW_COMMENT_POPOVER_CLOSE_DELAY_MS = 140;

const MAX_PREVIEW_LINES = 14;

export interface ReviewCommentChipProps {
  comment: ReviewCommentContext;
  disabled?: boolean;
  onRemove?: (commentId: string) => void;
}

export function ReviewCommentChip({ comment, disabled = false, onRemove }: ReviewCommentChipProps) {
  const [open, setOpen] = React.useState(false);
  const [pinned, setPinned] = React.useState(false);
  const [copied, setCopied] = React.useState(false);

  const pinnedRef = React.useRef(false);
  const hoverTimerRef = React.useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const copyTimerRef = React.useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const triggerRef = React.useRef<HTMLButtonElement | null>(null);
  const contentRef = React.useRef<HTMLDivElement | null>(null);

  const contentId = React.useId();
  const titleId = React.useId();

  const clearHoverTimer = React.useCallback(() => {
    if (hoverTimerRef.current !== undefined) {
      clearTimeout(hoverTimerRef.current);
      hoverTimerRef.current = undefined;
    }
  }, []);

  React.useEffect(() => {
    return () => {
      clearHoverTimer();
      if (copyTimerRef.current !== undefined) clearTimeout(copyTimerRef.current);
    };
  }, [clearHoverTimer]);

  const openPopover = React.useCallback(
    (pin: boolean) => {
      clearHoverTimer();
      if (pin) {
        pinnedRef.current = true;
        setPinned(true);
      }
      setOpen(true);
    },
    [clearHoverTimer],
  );

  const closePopover = React.useCallback(
    (restoreTriggerFocus = false) => {
      clearHoverTimer();
      const closingSurface = contentRef.current;
      pinnedRef.current = false;
      setPinned(false);
      setOpen(false);
      if (restoreTriggerFocus) {
        returnFocus([triggerRef.current], { closing: closingSurface, preventScroll: true });
      }
    },
    [clearHoverTimer],
  );

  const togglePin = React.useCallback(() => {
    if (open && pinnedRef.current) {
      closePopover(false);
    } else {
      openPopover(true);
    }
  }, [closePopover, open, openPopover]);

  const scheduleHoverOpen = React.useCallback(
    (event: React.PointerEvent) => {
      if (event.pointerType === "touch") return;
      clearHoverTimer();
      if (!open) {
        hoverTimerRef.current = setTimeout(() => {
          openPopover(false);
        }, REVIEW_COMMENT_POPOVER_OPEN_DELAY_MS);
      }
    },
    [clearHoverTimer, open, openPopover],
  );

  const scheduleHoverClose = React.useCallback(() => {
    clearHoverTimer();
    if (open && !pinnedRef.current) {
      hoverTimerRef.current = setTimeout(() => {
        if (!pinnedRef.current) closePopover(false);
      }, REVIEW_COMMENT_POPOVER_CLOSE_DELAY_MS);
    }
  }, [clearHoverTimer, closePopover, open]);

  const handleCopy = React.useCallback(async () => {
    openPopover(true);
    const formatted = formatReviewCommentsForPrompt([comment]);
    try {
      await navigator.clipboard.writeText(formatted);
      setCopied(true);
      if (copyTimerRef.current !== undefined) clearTimeout(copyTimerRef.current);
      copyTimerRef.current = setTimeout(() => setCopied(false), 1500);
    } catch {
      toast.error("Couldn't copy review comment.");
    }
  }, [comment, openPopover]);

  const shortName = reviewCommentFileName(comment.filePath);
  const chipLabel = `${shortName} · ${comment.rangeLabel}`;
  const excerptLines = React.useMemo(
    () => (comment.excerpt ? comment.excerpt.split("\n") : []),
    [comment.excerpt],
  );
  const previewLines = excerptLines.slice(0, MAX_PREVIEW_LINES);
  const omittedLineCount = Math.max(0, excerptLines.length - previewLines.length);
  const canRemove = Boolean(onRemove);
  const SourceIcon = comment.source === "diff" ? GitCompareArrows : FileCode2;

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (!next) closePopover(false);
      }}
    >
      <PopoverPrimitive.Anchor asChild>
        <li
          data-review-comment-chip={comment.id}
          data-review-comment-pinned={pinned ? "true" : undefined}
          className={cn(
            "inline-flex min-h-9 min-w-0 max-w-full items-center rounded-control border-0 text-primary transition-colors duration-(--motion-duration) ease-standard composer-context-chip-enter",
            pinned ? "bg-list-selection" : "bg-control hover:bg-control-hover",
            canRemove && "pr-0.5",
          )}
        >
          <button
            ref={triggerRef}
            type="button"
            data-review-comment-trigger={comment.id}
            aria-expanded={open}
            aria-controls={open ? contentId : undefined}
            aria-label={`Inspect review comment on ${comment.filePath} ${comment.rangeLabel}`}
            className={cn(
              "inline-flex min-h-9 min-w-0 cursor-default items-center gap-1.5 rounded-control border-0 bg-transparent pl-2.5 text-left outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring",
              canRemove ? "pr-1.5" : "pr-2.5",
            )}
            onPointerEnter={scheduleHoverOpen}
            onPointerLeave={scheduleHoverClose}
            onClick={togglePin}
          >
            <SourceIcon aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />
            <span className="max-w-[14rem] truncate font-mono text-small text-primary">
              {chipLabel}
            </span>
          </button>
          {canRemove ? (
            <button
              type="button"
              disabled={disabled}
              data-review-comment-remove={comment.id}
              aria-label={`Remove ${shortName} ${comment.rangeLabel}`}
              onClick={() => {
                closePopover(false);
                onRemove?.(comment.id);
              }}
              className="grid size-8 shrink-0 cursor-default place-items-center rounded-control border-0 bg-transparent text-tertiary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover hover:text-primary active:bg-list-selection focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring disabled:pointer-events-none disabled:opacity-45"
            >
              <X aria-hidden="true" className="size-3.5" />
            </button>
          ) : null}
        </li>
      </PopoverPrimitive.Anchor>
      <PopoverContent
        ref={contentRef}
        id={contentId}
        aria-labelledby={titleId}
        side="top"
        align="start"
        sideOffset={8}
        collisionPadding={8}
        data-review-comment-popover={comment.id}
        data-pinned={pinned ? "true" : "false"}
        onOpenAutoFocus={(event) => {
          if (!pinnedRef.current) event.preventDefault();
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
        }}
        onEscapeKeyDown={() => {
          closePopover(true);
        }}
        onInteractOutside={(event) => {
          if (triggerRef.current?.contains(event.target as Node)) {
            event.preventDefault();
          }
        }}
        onPointerEnter={clearHoverTimer}
        onPointerLeave={scheduleHoverClose}
        className="max-h-[min(70vh,480px)] w-[min(92vw,380px)] overflow-hidden rounded-popover border-0 bg-popover p-0 text-primary shadow-popover outline-none"
      >
        <div className="flex items-center justify-between gap-2 border-b border-separator bg-well px-3 py-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <SourceIcon aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />
            <Text
              id={titleId}
              variant="small-strong"
              className="min-w-0 truncate font-mono"
              title={comment.filePath}
            >
              {comment.filePath}
            </Text>
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <Badge color="blue" className="h-5 px-1.5 font-mono text-mini">
              {comment.rangeLabel}
            </Badge>
            <Button
              variant="transparent"
              size="small"
              iconOnly
              aria-label={copied ? "Copied review comment" : "Copy review comment"}
              title={copied ? "Copied" : "Copy review comment"}
              onClick={() => void handleCopy()}
              className="size-7 text-tertiary hover:text-primary"
            >
              {copied ? (
                <Check aria-hidden="true" className="size-3.5 text-status-green" />
              ) : (
                <Copy aria-hidden="true" className="size-3.5" />
              )}
            </Button>
          </div>
        </div>

        {comment.comment ? (
          <div className="border-b border-separator px-3 py-2">
            <p className="m-0 whitespace-pre-wrap break-words text-small text-primary">
              {comment.comment}
            </p>
          </div>
        ) : null}

        {previewLines.length > 0 ? (
          <div className="max-h-52 overflow-auto bg-background py-1.5 font-mono text-mini leading-[18px]">
            {previewLines.map((line, index) => {
              const isAdd = comment.source === "diff" && line.startsWith("+");
              const isDel = comment.source === "diff" && line.startsWith("-");
              return (
                <div
                  key={index}
                  className={cn(
                    "whitespace-pre px-3 py-0.5 text-primary",
                    isAdd && "bg-status-green-surface",
                    isDel && "bg-status-red-surface",
                  )}
                >
                  {line || " "}
                </div>
              );
            })}
            {omittedLineCount > 0 ? (
              <div className="px-3 pt-1 font-sans text-mini text-tertiary">
                +{omittedLineCount} more {omittedLineCount === 1 ? "line" : "lines"}
              </div>
            ) : null}
          </div>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}

export interface ReviewCommentChipsProps {
  comments: readonly ReviewCommentContext[];
  disabled?: boolean;
  onRemove?: (commentId: string) => void;
}

export function ReviewCommentChips({
  comments,
  disabled = false,
  onRemove,
}: ReviewCommentChipsProps) {
  if (comments.length === 0) return null;
  return (
    <div className="mb-1.5 px-1.5">
      <ul aria-label="Attached review comments" className="flex flex-wrap gap-1.5">
        {comments.map((comment) => (
          <ReviewCommentChip
            key={comment.id}
            comment={comment}
            disabled={disabled}
            onRemove={onRemove}
          />
        ))}
      </ul>
    </div>
  );
}
