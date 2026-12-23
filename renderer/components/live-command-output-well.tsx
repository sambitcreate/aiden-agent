import * as React from "react";
import {
  getLiveToolOutput,
  subscribeLiveToolOutput,
  type LiveToolOutputSnapshot,
} from "../lib/chat-terminal-sync";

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

export function LiveCommandOutputWell({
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

export const TickerLiveCommandOutput = React.memo(function TickerLiveCommandOutput({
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
