import * as React from "react";
import { ArrowDownToLine, Square } from "lucide-react";
import { prefersReducedMotion } from "../lib/appearance-runtime";
import { observeResize } from "../lib/observe-resize";
import {
  subagentDetailGrowthAction,
  subagentDetailIsAwayFromLatest,
} from "../lib/subagent-panel-state";
import { cn } from "../lib/ui-utils";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";
import { Button, Callout, Text } from "./ui";

export type SubagentAutoScrollResetPosition = "top" | "bottom";

export interface UseSubagentAutoScrollOptions {
  runId: string;
  revision: number;
  resetPosition: SubagentAutoScrollResetPosition;
}

export interface SubagentAutoScrollState {
  scrollRef: React.RefObject<HTMLDivElement | null>;
  awayFromLatest: boolean;
  updateScrollPosition: () => void;
  markUserNavigation: () => void;
  jumpToLatest: () => void;
}

export function useSubagentAutoScroll({
  runId,
  revision,
  resetPosition,
}: UseSubagentAutoScrollOptions): SubagentAutoScrollState {
  const scrollRef = React.useRef<HTMLDivElement | null>(null);
  const userNavigatedRef = React.useRef(false);
  const followGrowthRef = React.useRef(false);
  const previousRunRef = React.useRef<{ runId: string; revision: number } | null>(null);
  const [awayFromLatest, setAwayFromLatest] = React.useState(false);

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

  // check-aiden-rules: allow no-unreasoned-state-sync syncs DOM scroll position and resets awayFromLatest state when run/revision changes
  React.useLayoutEffect(() => {
    const element = scrollRef.current;
    if (!element || typeof window === "undefined") return;
    const next = { runId, revision };
    const action = subagentDetailGrowthAction(
      previousRunRef.current,
      next,
      userNavigatedRef.current,
    );
    previousRunRef.current = next;
    if (action === "reset") {
      userNavigatedRef.current = false;
      if (resetPosition === "bottom") {
        followGrowthRef.current = true;
        element.scrollTop = element.scrollHeight;
      } else {
        followGrowthRef.current = false;
        element.scrollTop = 0;
      }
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
  }, [resetPosition, revision, runId, updateScrollPosition]);

  React.useEffect(() => {
    const element = scrollRef.current;
    if (!element) return;
    const onResize = () => {
      if (followGrowthRef.current && !userNavigatedRef.current) {
        element.scrollTop = element.scrollHeight;
        setAwayFromLatest(false);
        return;
      }
      updateScrollPosition();
    };
    const unsubscribes = [observeResize(element, onResize)];
    if (element.firstElementChild) {
      unsubscribes.push(observeResize(element.firstElementChild, onResize));
    }
    return () => {
      for (const unsubscribe of unsubscribes) unsubscribe();
    };
  }, [updateScrollPosition]);

  const markUserNavigation = React.useCallback(() => {
    userNavigatedRef.current = true;
    followGrowthRef.current = false;
  }, []);

  const jumpToLatest = React.useCallback(() => {
    const element = scrollRef.current;
    if (!element) return;
    element.scrollTo({
      top: element.scrollHeight,
      behavior: prefersReducedMotion() ? "auto" : "smooth",
    });
    userNavigatedRef.current = false;
    followGrowthRef.current = true;
    setAwayFromLatest(false);
  }, []);

  return {
    scrollRef,
    awayFromLatest,
    updateScrollPosition,
    markUserNavigation,
    jumpToLatest,
  };
}

export interface SubagentStopButtonProps {
  run: SubagentRunSnapshot;
  label: string;
  onStop: (run: SubagentRunSnapshot) => Promise<void> | void;
  stopPending?: boolean;
  className?: string;
}

export function SubagentStopButton({
  run,
  label,
  onStop,
  stopPending = false,
  className,
}: SubagentStopButtonProps) {
  const invokeStop = async () => {
    if (stopPending) return;
    try {
      await onStop(run);
    } catch {
      // The owner boundary retains and presents stop failures through stopError.
    }
  };

  return (
    <Button
      variant="muted"
      size="small"
      disabled={stopPending}
      aria-label={stopPending ? `Stopping ${run.label}` : `${label} ${run.label}`}
      aria-busy={stopPending ? true : undefined}
      onClick={() => void invokeStop()}
      className={cn("motion-reduce:transition-none", className)}
    >
      <Square aria-hidden="true" className="size-3" />
      {stopPending ? "Stopping…" : label}
    </Button>
  );
}

export interface SubagentHelperRefreshErrorCalloutProps {
  message: string;
  onRetryRefresh?: () => void;
}

export function SubagentHelperRefreshErrorCallout({
  message,
  onRetryRefresh,
}: SubagentHelperRefreshErrorCalloutProps) {
  return (
    <Callout role="note" data-subagent-helper-refresh-error="true">
      <Text as="p" variant="small" color="secondary">
        {message}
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
  );
}

export interface SubagentControlErrorCalloutProps {
  title?: string;
  message: string;
}

export function SubagentControlErrorCallout({ title, message }: SubagentControlErrorCalloutProps) {
  return (
    <Callout color="red" role="note" data-subagent-control-error="true">
      {title ? (
        <Text variant="small-strong" color="red">
          {title}
        </Text>
      ) : null}
      <Text as="p" variant="small" color="secondary">
        {message}
      </Text>
    </Callout>
  );
}

export interface SubagentJumpToLatestButtonProps {
  visible: boolean;
  onClick: () => void;
}

export function SubagentJumpToLatestButton({ visible, onClick }: SubagentJumpToLatestButtonProps) {
  if (!visible) return null;
  return (
    <Button
      variant="glass"
      size="small"
      className="absolute bottom-3 right-3 motion-reduce:transition-none"
      onClick={onClick}
      data-subagent-jump-latest="true"
    >
      <ArrowDownToLine aria-hidden="true" className="size-3.5" />
      Jump to latest
    </Button>
  );
}
