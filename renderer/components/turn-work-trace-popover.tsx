import * as React from "react";
import { ActivityFeed } from "./activity-feed";
import { ReasoningBlock } from "./reasoning-block";
import { Text } from "./ui-core";
import { Popover, PopoverContent, PopoverTrigger } from "./ui-overlays";
import { hasActiveThinkingStep, type GenerationTimeline } from "../shared/generation-timeline";

export interface TurnWorkTracePopoverProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  timeline: GenerationTimeline | null | undefined;
  reasoning?: string | null;
  suppressedNarration?: readonly string[];
  streaming?: boolean;
  align?: "start" | "end";
  trigger: React.ReactNode;
}

/**
 * Opt-in Work Trace inspector anchored to a turn's quiet action trigger or
 * working bubble. Radix Popover keeps its body unmounted while closed so
 * historical turns carry zero hidden DOM or observer cost.
 */
export const TurnWorkTracePopover = React.memo(function TurnWorkTracePopover({
  open,
  onOpenChange,
  timeline,
  reasoning,
  suppressedNarration,
  streaming = false,
  align = "start",
  trigger,
}: TurnWorkTracePopoverProps) {
  const hasSteps = Boolean(timeline?.steps.length);
  const hasReasoning = Boolean(reasoning && /\S/u.test(reasoning));
  const hasSuppressed = Boolean(suppressedNarration?.length);
  const reasoningActive = Boolean(
    open && streaming && (!timeline?.steps.length || hasActiveThinkingStep(timeline)),
  );

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent
        align={align}
        sideOffset={6}
        className="max-h-[min(24rem,60vh,var(--radix-popover-content-available-height))] w-[min(28rem,calc(100vw-2rem))] overflow-y-auto p-3"
      >
        {open ? (
          <div className="flex flex-col gap-3" data-turn-work-trace="">
            <div className="flex items-center justify-between gap-2 border-b border-separator pb-2">
              <Text variant="small-strong" color="primary">
                Work trace
              </Text>
              <Text variant="mini" color="tertiary">
                {streaming ? "Live" : "Completed"}
              </Text>
            </div>

            {hasReasoning ? (
              <ReasoningBlock
                content={reasoning ?? ""}
                streaming={reasoningActive}
                active={reasoningActive}
                label="Reasoning"
              />
            ) : null}

            {hasSteps ? (
              <ActivityFeed
                timeline={timeline ?? null}
                animate={false}
                mode="verbose"
                retainDetails
              />
            ) : null}

            {hasSuppressed ? (
              <div className="flex flex-col gap-1.5 border-t border-separator pt-2">
                <Text variant="mini" color="tertiary">
                  Intermediate notes
                </Text>
                {suppressedNarration?.map((note, index) => (
                  <Text
                    key={index}
                    variant="small"
                    color="secondary"
                    as="p"
                    className="whitespace-pre-wrap"
                  >
                    {note}
                  </Text>
                ))}
              </div>
            ) : null}

            {!hasSteps && !hasReasoning && !hasSuppressed ? (
              <Text variant="small" color="tertiary">
                No tool calls or thinking steps were recorded for this reply.
              </Text>
            ) : null}
          </div>
        ) : null}
      </PopoverContent>
    </Popover>
  );
});
