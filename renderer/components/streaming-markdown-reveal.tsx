import * as React from "react";
import { MARKDOWN_CLASSNAME, MarkdownBlocks } from "./markdown";
import { useScrollAreaContentGrowth } from "./ui-scroll-area";
import { useReduceMotion } from "../lib/use-reduce-motion";
import {
  advanceStreamingRevealGate,
  INITIAL_STREAMING_REVEAL_GATE,
  IncrementalMarkdownBlockSplitter,
  STREAMING_REVEAL_FADE_MS,
  StreamingRevealParser,
  streamingRevealHandoffDelay,
  streamingRevealVisibleEnd,
  type StreamingRevealGateInput,
} from "../lib/streaming-reveal";

interface StreamingMarkdownRevealProps {
  imageScope?: string;
  content: string;
  /** The turn ended: show everything now and hand over to the saved reply. */
  complete?: boolean;
  /** Paint previously received text immediately. Only subsequent live text waits on the gate. */
  replayedTextLength?: number;
  /** A tool step closed the text: it joins at the next release, still gated. */
  closed?: boolean;
  onHandoffComplete?: () => void;
  richLinks?: boolean;
}

export const StreamingMarkdownReveal = React.memo(function StreamingMarkdownReveal({
  imageScope,
  content,
  complete = false,
  replayedTextLength = 0,
  closed = false,
  onHandoffComplete,
  richLinks = false,
}: StreamingMarkdownRevealProps) {
  const reducedMotion = useReduceMotion();
  const gateRef = React.useRef(INITIAL_STREAMING_REVEAL_GATE);
  const [gate, setGate] = React.useState(INITIAL_STREAMING_REVEAL_GATE);
  const inputRef = React.useRef<StreamingRevealGateInput>({
    content,
    complete,
    closed,
    reducedMotion,
  });
  inputRef.current = { content, complete, closed, reducedMotion };

  // New text joins at whole-block boundaries, at most every few hundred ms;
  // the layout pass applies each release before paint so follow stays pinned.
  React.useLayoutEffect(() => {
    let timer = 0;
    const release = () => {
      const now = performance.now();
      const { gate: next, nextAt } = advanceStreamingRevealGate(
        gateRef.current,
        inputRef.current,
        now,
      );
      if (next.text !== gateRef.current.text) setGate(next);
      gateRef.current = next;
      if (nextAt !== null) timer = window.setTimeout(release, Math.max(0, nextAt - now));
    };
    release();
    return () => window.clearTimeout(timer);
  }, [content, complete, closed, reducedMotion]);

  // The end of the turn shows everything in this render. Reduced motion shows
  // all the text the gate has released, at the same cadence as the reveal.
  const released = complete ? content : content.startsWith(gate.text) ? gate.text : "";
  const parserRef = React.useRef<StreamingRevealParser | null>(null);
  parserRef.current ??= new StreamingRevealParser();
  const parser = parserRef.current;
  // Closed text that has fully joined has no unfinished tail to hold back.
  const parsedComplete = complete || reducedMotion || (closed && released === content);
  const blocks = React.useMemo(
    () => parser.parse(released, parsedComplete),
    [parser, parsedComplete, released],
  );

  // New blocks keep fading in until the last release has finished its fade;
  // a reply that mounts finished shows at once.
  const [fadeDone, setFadeDone] = React.useState(complete);
  React.useEffect(() => {
    if (!complete) {
      setFadeDone(false);
      return;
    }
    const timer = window.setTimeout(
      () => setFadeDone(true),
      reducedMotion ? 0 : STREAMING_REVEAL_FADE_MS,
    );
    return () => window.clearTimeout(timer);
  }, [complete, reducedMotion]);

  // The released text renders as one document, exactly like a reply loaded
  // from history: reference links, footnotes, and loose lists resolve across
  // blocks. Blocks keep their elements as the text grows, so the finished
  // reply settles in place.
  // A tail the deadline released shows as written, even unfinished.
  const visibleEnd = reducedMotion
    ? released.length
    : Math.min(
        released.length,
        Math.max(streamingRevealVisibleEnd(blocks, Number.POSITIVE_INFINITY), gate.flushed),
      );
  const source = complete ? content : content.slice(0, Math.max(visibleEnd, replayedTextLength));
  const notifyContentGrew = useScrollAreaContentGrowth();
  const previousSourceRef = React.useRef("");
  React.useLayoutEffect(() => {
    if (source === previousSourceRef.current) return;
    previousSourceRef.current = source;
    notifyContentGrew?.();
  }, [notifyContentGrew, source]);

  const handoffNotified = React.useRef(false);
  const notifyHandoffComplete = React.useCallback(() => {
    if (handoffNotified.current) return;
    handoffNotified.current = true;
    onHandoffComplete?.();
  }, [onHandoffComplete]);

  React.useEffect(() => {
    // Only the turn's end hands over; text closed by a tool step waits for it.
    if (!complete || !onHandoffComplete || handoffNotified.current) return;
    const delay = streamingRevealHandoffDelay(reducedMotion);
    const timer = window.setTimeout(notifyHandoffComplete, delay);
    return () => window.clearTimeout(timer);
  }, [complete, notifyHandoffComplete, onHandoffComplete, reducedMotion]);

  const blockSplitterRef = React.useRef<IncrementalMarkdownBlockSplitter | null>(null);
  blockSplitterRef.current ??= new IncrementalMarkdownBlockSplitter();
  const blockSplitter = blockSplitterRef.current;
  const markdownBlocks = React.useMemo(() => blockSplitter.parse(source), [blockSplitter, source]);

  return (
    <div
      className={`streaming-reveal ${MARKDOWN_CLASSNAME}`}
      data-streaming={
        fadeDone || (replayedTextLength > 0 && source.length <= replayedTextLength) ? undefined : ""
      }
    >
      <MarkdownBlocks
        content={source}
        blocks={markdownBlocks}
        richLinks={richLinks}
        streaming={!complete}
        imageScope={imageScope}
      />
    </div>
  );
});
