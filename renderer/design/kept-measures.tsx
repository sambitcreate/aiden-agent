// Kept measurements on the board (design mode v2 Phase 4c, S196–S198, S205,
// S206). Each app or file frame's kept measurements are drawn as dimension
// lines in canvas units, following the page's scroll; each one's first label
// is a button that opens a small popover with the distances and Remove.
// `useKeptMeasureLocator` finds the ends again after every reload and hot
// update, trusting selectors only (S205).

import { useStore, ViewportPortal } from "@xyflow/react";
import { Trash2 } from "lucide-react";
import * as React from "react";
import { Button, Popover, PopoverContent, PopoverTrigger } from "../components/ui";
import { cn } from "../lib/ui-utils";
import type { DesignBridgeMessage } from "../shared/design-canvas/bridge-messages";
import {
  applyMeasureLocate,
  canKeepMeasures,
  measureDistances,
  measureLabel,
  measureLocateItems,
  unfoundMeasureEnds,
  type DesignMeasure,
  type DesignMeasureEnd,
} from "../shared/design-canvas/measures";
import type { DesignCanvas, DesignFrame } from "../shared/design-canvas/schema";
import { pagePlace, type FrameScroll } from "./comment-geometry";
import { useFramesShowingErrorCard } from "./app-frame-feedback";
import {
  frameScroll,
  onAnyFrameEvent,
  onFrameEvent,
  onFrameProbeGone,
  requestFromFrame,
} from "./frame-probe";
import { clipSegment, measureSegments, type Box, type MeasureSegment } from "./measure-geometry";
import { DESIGN_FRAME_HEADER_PX } from "./nodes/design-node-context";

/** Below this zoom labels can't be read and frames stop being live (S77). */
export const KEPT_MEASURES_MIN_ZOOM = 0.25;
const LOCATE_TIMEOUT_MS = 2000;
/** After a hot update: how long the page settles, and the one retry's wait (S205, as comments, S125). */
const HMR_SETTLE_MS = 250;
const HMR_RETRY_MS = 500;
const TOP: FrameScroll = Object.freeze({ x: 0, y: 0 });

type Anchors = Extract<DesignBridgeMessage, { type: "anchors" }>;
type Change = (mutate: (doc: DesignCanvas) => DesignCanvas, options?: { record?: boolean }) => void;

/** An end's page rect as a canvas box. */
function canvasBox(frame: DesignFrame, end: DesignMeasureEnd, scroll: FrameScroll): Box {
  const start = pagePlace(frame, [end.rect.x, end.rect.y], scroll);
  const stop = pagePlace(frame, [end.rect.x + end.rect.w, end.rect.y + end.rect.h], scroll);
  return { left: start.x, top: start.y, right: stop.x, bottom: stop.y };
}

/** The frame's page area on the canvas, below its header. */
function bodyBox(frame: DesignFrame): Box {
  return {
    left: frame.x,
    top: frame.y + DESIGN_FRAME_HEADER_PX,
    right: frame.x + frame.w,
    bottom: frame.y + frame.h,
  };
}

const signedPx = (value: number) => (value < 0 ? `−${-value} px` : `${value} px`);

export type KeptLabel = { x: number; y: number; text: string };
/** What the board draws for one measurement: its lines and their labels, the first being the button. */
export type KeptMarks = { lines: MeasureSegment[]; labels: KeptLabel[] };

const within = (box: Box, x: number, y: number) =>
  x >= box.left && x <= box.right && y >= box.top && y <= box.bottom;

/**
 * The measurement's lines on the canvas, cut to its frame's page, each with its
 * label at its middle. A measurement with no distance to draw (a child that
 * fills its parent, siblings that touch or overlap) keeps one label where the
 * ends meet, the middle of their overlap, while that place is on the page (S303).
 */
export function keptMarks(
  frame: DesignFrame,
  measure: DesignMeasure,
  scroll: FrameScroll = TOP,
): KeptMarks {
  const body = bodyBox(frame);
  const from = canvasBox(frame, measure.from, scroll);
  const to = canvasBox(frame, measure.to, scroll);
  const segments = measureSegments(from, to, measure.gaps);
  if (segments.some((segment) => segment.length > 0)) {
    const lines = segments.flatMap((segment) => clipSegment(segment, body) ?? []);
    return {
      lines,
      labels: lines.map((segment) => ({
        x: segment.vertical ? segment.x : segment.x + segment.length / 2,
        y: segment.vertical ? segment.y + segment.length / 2 : segment.y,
        text: signedPx(segment.value),
      })),
    };
  }
  const left = Math.max(from.left, to.left);
  const right = Math.min(from.right, to.right);
  const top = Math.max(from.top, to.top);
  const bottom = Math.min(from.bottom, to.bottom);
  const meet = right >= left && bottom >= top;
  const x = meet ? (left + right) / 2 : (from.left + from.right) / 2;
  const y = meet ? (top + bottom) / 2 : (from.top + from.bottom) / 2;
  if (!within(body, x, y)) return { lines: [], labels: [] };
  return {
    lines: [],
    labels: [{ x, y, text: segments[0] ? signedPx(segments[0].value) : "overlap" }],
  };
}

/** How people read an end in the popover: `h1 "Pricing"`. */
function endName(end: DesignMeasureEnd): string {
  const text = end.text.trim();
  if (!text) return end.tag;
  return `${end.tag} "${text.length > 32 ? `${text.slice(0, 31).trimEnd()}…` : text}"`;
}

/**
 * Redraws when a measured frame's page scrolls, loads anew or goes away (S206).
 * The probe's own scroll map is the one source: it is updated before these
 * listeners run, so `frameScroll` is read straight from it. Frames without
 * measurements, or on another page, aren't listened to.
 */
function useFrameScrolls(frameIds: readonly string[]): (frameId: string) => FrameScroll {
  const [, redraw] = React.useReducer((count: number) => count + 1, 0);
  const key = frameIds.join("\n");
  React.useEffect(() => {
    const ids = key ? key.split("\n") : [];
    const stops = ids.flatMap((frameId) => [
      onFrameEvent(frameId, (event) => {
        if (event.type === "scroll" || event.type === "ready") redraw();
      }),
      onFrameProbeGone(frameId, redraw),
    ]);
    // A scroll that came while these frames weren't listened to (another page, no measurements yet).
    redraw();
    return () => {
      for (const stop of stops) stop();
    };
  }, [key]);
  return frameScroll;
}

export function KeptMeasures({
  doc,
  pageId,
  entered,
  hiddenFor,
  hidden,
  presenting,
  onRemove,
  onClosed,
}: {
  doc: DesignCanvas;
  pageId: string;
  entered: string | null;
  /** Frames whose measurements step aside: the one ⌥ is measuring on. */
  hiddenFor: ReadonlySet<string>;
  /** The canvas is behind the stacked Chat pane. */
  hidden: boolean;
  presenting: boolean;
  onRemove(frameId: string, id: string): void;
  /** After Remove: the canvas takes focus back. */
  onClosed(): void;
}): React.JSX.Element | null {
  const zoom = useStore((state) => state.transform[2]) || 1;
  const [openKey, setOpenKey] = React.useState<string | null>(null);
  const frames = React.useMemo(
    () =>
      doc.frames.filter(
        (frame) =>
          frame.pageId === pageId &&
          canKeepMeasures(frame.kind) &&
          !frame.hidden &&
          (frame.measures?.length ?? 0) > 0,
      ),
    [doc, pageId],
  );
  const scrollOf = useFrameScrolls(React.useMemo(() => frames.map((frame) => frame.id), [frames]));
  const withCards = useFramesShowingErrorCard();
  const off = presenting || hidden || zoom < KEPT_MEASURES_MIN_ZOOM;

  const drawn = off
    ? []
    : frames.flatMap((frame) => {
        // Not on the entered frame, the one ⌥ is measuring on, or one showing its error card (S198).
        if (frame.id === entered || hiddenFor.has(frame.id) || withCards.has(frame.id)) return [];
        const scroll = scrollOf(frame.id);
        return (frame.measures ?? []).flatMap((measure) => {
          const marks = keptMarks(frame, measure, scroll);
          return marks.labels.length > 0 ? [{ frame, measure, ...marks }] : [];
        });
      });
  // An open popover closes for good when its measurement stops being drawn, for
  // any reason (S204), so it can't pop open again by itself when it comes back.
  const openShown =
    openKey !== null && drawn.some(({ frame, measure }) => `${frame.id}:${measure.id}` === openKey);
  React.useEffect(() => {
    if (openKey !== null && !openShown) setOpenKey(null);
  }, [openKey, openShown]);
  if (drawn.length === 0) return null;

  const at = (x: number, y: number): React.CSSProperties => ({
    position: "absolute",
    left: 0,
    top: 0,
    transformOrigin: "0 0",
    transform: `translate(${x}px, ${y}px) scale(${1 / zoom})`,
  });

  return (
    <ViewportPortal>
      {/* Not chrome: Copy as image keeps them, as marks on the board (S194). */}
      <div data-design-kept-measures="" className="contents">
        <svg
          aria-hidden
          className="pointer-events-none absolute left-0 top-0 overflow-visible"
          width="1"
          height="1"
        >
          {drawn.flatMap(({ frame, measure, lines }) =>
            lines.map((segment, index) => (
              <line
                key={`${frame.id}:${measure.id}:${index}`}
                data-state={measure.state}
                x1={segment.x}
                y1={segment.y}
                x2={segment.vertical ? segment.x : segment.x + segment.length}
                y2={segment.vertical ? segment.y + segment.length : segment.y}
                className="design-kept-measure-line"
              />
            )),
          )}
        </svg>
        {drawn.map(({ frame, measure, labels }) => {
          const key = `${frame.id}:${measure.id}`;
          return labels.map(({ x, y, text }, index) => {
            const stale = measure.state === "stale";
            // Type and corners come from design-canvas.css, which a button's global reset can't beat.
            // A stale label sits on an opaque neutral surface: the page under it can be any colour.
            const chip = cn(
              "design-kept-measure-label absolute left-0 top-0 -translate-x-1/2 -translate-y-1/2 whitespace-nowrap px-1",
              stale
                ? "bg-popover text-secondary shadow-control"
                : "bg-fill-accent text-fill-accent-foreground",
            );
            if (index > 0) {
              return (
                <div key={`${key}:${index}`} style={at(x, y)} className="pointer-events-none">
                  <span aria-hidden className={chip}>
                    {text}
                  </span>
                </div>
              );
            }
            return (
              <div key={key} style={at(x, y)}>
                <MeasurePopover
                  measure={measure}
                  open={openKey === key}
                  onOpenChange={(open) => setOpenKey(open ? key : null)}
                  onRemove={() => {
                    setOpenKey(null);
                    onRemove(frame.id, measure.id);
                    onClosed();
                  }}
                >
                  <button
                    type="button"
                    aria-label={measureLabel(measure)}
                    data-design-measure-label=""
                    className={cn(
                      chip,
                      "nodrag nopan pointer-events-auto outline-none focus-visible:ring-2 focus-visible:ring-focus-ring",
                    )}
                  >
                    {text}
                  </button>
                </MeasurePopover>
              </div>
            );
          });
        })}
      </div>
    </ViewportPortal>
  );
}

function MeasurePopover({
  measure,
  open,
  onOpenChange,
  onRemove,
  children,
}: {
  measure: DesignMeasure;
  open: boolean;
  onOpenChange(open: boolean): void;
  onRemove(): void;
  children: React.ReactElement;
}) {
  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>{children}</PopoverTrigger>
      <PopoverContent
        aria-label="Kept measurement"
        align="start"
        className="w-72 p-3"
        // Portalled to body: ⌘F in here is still the canvas's (S202), and Copy as image leaves it out.
        data-command-scope="designCanvas"
        data-design-chrome=""
        onKeyDown={(event) => {
          if (event.key !== "Delete" && event.key !== "Backspace") return;
          event.preventDefault();
          onRemove();
        }}
      >
        <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1">
          <dt className="text-small text-secondary">From</dt>
          <dd className="truncate font-mono text-small text-primary">{endName(measure.from)}</dd>
          <dt className="text-small text-secondary">To</dt>
          <dd className="truncate font-mono text-small text-primary">{endName(measure.to)}</dd>
          <dt className="text-small text-secondary">Distance</dt>
          <dd className="font-mono text-small text-primary">{measureDistances(measure)}</dd>
        </dl>
        {measure.state === "stale" ? (
          <p className="mt-2 rounded-control bg-status-warning-surface px-2 py-1.5 text-small text-primary">
            Not found on the page now. These are the last distances seen.
          </p>
        ) : null}
        <div className="mt-3 flex justify-end">
          <Button variant="muted" size="small" onClick={onRemove}>
            <Trash2 aria-hidden />
            Remove
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}

/**
 * Finds every live frame's kept measurements again (S196, S205): on a page's
 * `ready`, and 250 ms after a hot update with one more look 500 ms later for
 * ends not found. The update is written without an undo step, and only when
 * something changed. A reply from an older page is dropped by `requestFromFrame`.
 */
export function useKeptMeasureLocator(input: {
  doc: DesignCanvas;
  live: ReadonlySet<string>;
  enabled: boolean;
  change: Change;
}): void {
  const { doc, live, enabled, change } = input;
  const docRef = React.useRef(doc);
  docRef.current = doc;
  const liveRef = React.useRef(live);
  liveRef.current = live;
  const changeRef = React.useRef(change);
  changeRef.current = change;

  // A layout effect: a page's first `ready` can arrive right after the commit that
  // mounts its frame, before passive effects run, and the probe doesn't replay it (S302).
  React.useLayoutEffect(() => {
    if (!enabled) return;
    let alive = true;
    const timers = new Set<ReturnType<typeof setTimeout>>();
    const later = (ms: number, run: () => void) => {
      const timer = setTimeout(() => {
        timers.delete(timer);
        if (alive) run();
      }, ms);
      timers.add(timer);
    };
    const locate = async (
      frameId: string,
      options: { keepUnfound?: boolean } = {},
    ): Promise<number> => {
      const frame = docRef.current.frames.find((entry) => entry.id === frameId);
      if (!frame || !canKeepMeasures(frame.kind) || !liveRef.current.has(frameId)) return 0;
      const items = measureLocateItems(frame);
      if (items.length === 0) return 0;
      const reply = await requestFromFrame<Anchors>(
        frameId,
        { type: "locate", requestId: crypto.randomUUID(), items },
        LOCATE_TIMEOUT_MS,
      );
      if (!alive || reply?.type !== "anchors") return 0;
      changeRef.current(
        (current) => {
          const latest = current.frames.find((entry) => entry.id === frameId);
          const measures = latest ? applyMeasureLocate(latest, reply.results, options) : null;
          if (!measures) return current;
          return {
            ...current,
            frames: current.frames.map((entry) =>
              entry === latest ? { ...entry, measures } : entry,
            ),
          };
        },
        { record: false },
      );
      const latest = docRef.current.frames.find((entry) => entry.id === frameId);
      return latest ? unfoundMeasureEnds(latest, reply.results) : 0;
    };
    const stop = onAnyFrameEvent((frameId, event) => {
      if (event.type === "ready") void locate(frameId);
      else if (event.type === "hmr") {
        later(HMR_SETTLE_MS, () => {
          void locate(frameId, { keepUnfound: true }).then((unfound) => {
            if (alive && unfound > 0) later(HMR_RETRY_MS, () => void locate(frameId));
          });
        });
      }
    });
    return () => {
      alive = false;
      stop();
      for (const timer of timers) clearTimeout(timer);
      timers.clear();
    };
  }, [enabled]);
}
