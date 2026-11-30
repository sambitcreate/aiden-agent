import { GripVertical } from "lucide-react";
import * as React from "react";
import type { GalleryItem } from "../../shared/images/ipc-types";
import {
  MAX_VIEWER_ZOOM,
  canZoom,
  clampPanForScale,
  clampSplitPercent,
  clampZoomScale,
  fitScale,
  stepZoomScale,
  wheelZoomScale,
  zoomAnchorPanForScale,
  type Point,
  type Size,
  type ViewerCompareMode,
} from "./viewer-core";

/** Movement, in pixels, after which a press on a zoomed image is a pan rather than a click. */
const PAN_THRESHOLD = 3;
const FIT_EPSILON = 0.002;

export interface StageZoom {
  actual: boolean;
  zoomed: boolean;
  percent: number;
  zoomable: boolean;
  canZoomIn: boolean;
  canZoomOut: boolean;
  toggle(): void;
  zoomIn(): void;
  zoomOut(): void;
}

/**
 * The image at fit or continuously zoomed (up to 400%) with wheel/pinch zoom and drag-to-pan.
 * A click toggles between fit and 100%, keeping the clicked spot under the pointer. At fit,
 * dragging the image starts a native drag of the file out of the window. Each image opens at fit.
 */
export function ViewerStage({
  item,
  entryKey,
  src,
  alt,
  loadingOriginal = false,
  onDragOut,
  onZoomState,
}: {
  item: GalleryItem;
  /** Unique entry identity so switching between duplicate-assetId images still resets zoom/pan. */
  entryKey?: string;
  /** The thumbnail until the original has decoded; empty while neither is available. */
  src: string;
  alt: string;
  /** True while the full-size original is being fetched/decoded. */
  loadingOriginal?: boolean;
  onDragOut(): void;
  /** Reports the zoom state and its controls, for the toolbar's keyboard-reachable buttons. */
  onZoomState?(zoom: StageZoom): void;
}) {
  const stage = React.useRef<HTMLDivElement>(null);
  const [box, setBox] = React.useState<Size>({ width: 0, height: 0 });
  /** null means Fit to Window; non-null is an explicit zoom scale. */
  const [customScale, setCustomScale] = React.useState<number | null>(null);
  const [pan, setPan] = React.useState<Point>({ x: 0, y: 0 });
  const press = React.useRef<{ x: number; y: number; origin: Point; moved: boolean } | null>(null);
  const resetKey = entryKey ?? item.assetId;
  // Stepping to another image starts it at fit; the stage itself stays mounted, so its measured size is kept.
  const [shown, setShown] = React.useState(resetKey);
  if (shown !== resetKey) {
    setShown(resetKey);
    setCustomScale(null);
    setPan({ x: 0, y: 0 });
  }
  const natural: Size = { width: item.width, height: item.height };
  const fit = fitScale(natural, box);
  const zoomable = canZoom(natural, box);
  const scale = customScale === null ? fit : clampZoomScale(customScale, fit, MAX_VIEWER_ZOOM);
  const zoomed = customScale !== null && scale > fit + FIT_EPSILON;
  const actual = zoomed;
  const percent = Math.max(1, Math.round(scale * 100));

  const zoomStateRef = React.useRef({ scale, fit, pan, natural, box });
  zoomStateRef.current = { scale, fit, pan, natural, box };

  React.useEffect(() => {
    const element = stage.current;
    if (!element || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry) setBox({ width: entry.contentRect.width, height: entry.contentRect.height });
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  // A resize can shrink the overhang; keep the pan inside it.
  React.useEffect(() => {
    if (zoomed) setPan((current) => clampPanForScale(current, natural, scale, box));
  }, [zoomed, scale, box.width, box.height, item.width, item.height]);

  const applyScaleAt = React.useCallback(
    (nextRawScale: number, point: Point) => {
      const { scale: currentScale, fit: currentFit, pan: currentPan, natural: currentNatural, box: currentBox } = zoomStateRef.current;
      const next = clampZoomScale(nextRawScale, currentFit, MAX_VIEWER_ZOOM);
      if (next <= currentFit + FIT_EPSILON) {
        setCustomScale(null);
        setPan({ x: 0, y: 0 });
      } else {
        setCustomScale(next);
        setPan(zoomAnchorPanForScale(point, currentPan, currentScale, next, currentNatural, currentBox));
      }
    },
    [],
  );

  // Non-passive wheel listener enables continuous wheel and trackpad pinch zoom without page zoom.
  React.useEffect(() => {
    const element = stage.current;
    if (!element) return;
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY === 0) return;
      event.preventDefault();
      const rect = element.getBoundingClientRect();
      const point: Point = {
        x: event.clientX - rect.left - rect.width / 2,
        y: event.clientY - rect.top - rect.height / 2,
      };
      const { scale: currentScale, fit: currentFit } = zoomStateRef.current;
      const delta = event.ctrlKey ? event.deltaY * 3 : event.deltaY;
      const next = wheelZoomScale(currentScale, delta, currentFit, MAX_VIEWER_ZOOM);
      applyScaleAt(next, point);
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, [applyScaleAt]);

  const toggleAt = React.useCallback(
    (point: Point) => {
      if (zoomed) {
        setCustomScale(null);
        setPan({ x: 0, y: 0 });
      } else if (zoomable) {
        applyScaleAt(1, point);
      }
    },
    [zoomed, zoomable, applyScaleAt],
  );

  const zoomIn = React.useCallback(() => {
    const { scale: currentScale, fit: currentFit } = zoomStateRef.current;
    applyScaleAt(stepZoomScale(currentScale, 1, currentFit, MAX_VIEWER_ZOOM), { x: 0, y: 0 });
  }, [applyScaleAt]);

  const zoomOut = React.useCallback(() => {
    const { scale: currentScale, fit: currentFit } = zoomStateRef.current;
    applyScaleAt(stepZoomScale(currentScale, -1, currentFit, MAX_VIEWER_ZOOM), { x: 0, y: 0 });
  }, [applyScaleAt]);

  const canZoomIn = scale < MAX_VIEWER_ZOOM - FIT_EPSILON;
  const canZoomOut = zoomed;

  React.useEffect(() => {
    onZoomState?.({
      actual,
      zoomed,
      percent,
      zoomable,
      canZoomIn,
      canZoomOut,
      toggle: () => toggleAt({ x: 0, y: 0 }),
      zoomIn,
      zoomOut,
    });
  }, [actual, zoomed, percent, zoomable, canZoomIn, canZoomOut, toggleAt, zoomIn, zoomOut, onZoomState]);

  const fromCentre = (event: React.MouseEvent): Point => {
    const rect = stage.current?.getBoundingClientRect();
    if (!rect) return { x: 0, y: 0 };
    return { x: event.clientX - rect.left - rect.width / 2, y: event.clientY - rect.top - rect.height / 2 };
  };

  const measured = box.width > 0 && box.height > 0;
  return (
    <div
      ref={stage}
      className="image-viewer-stage"
      data-zoom={zoomed ? "actual" : "fit"}
      data-zoomable={zoomable ? "true" : undefined}
      onPointerDown={(event) => {
        if (!zoomed || event.button !== 0) return;
        event.currentTarget.setPointerCapture(event.pointerId);
        press.current = { x: event.clientX, y: event.clientY, origin: pan, moved: false };
      }}
      onPointerMove={(event) => {
        const current = press.current;
        if (!current) return;
        const dx = event.clientX - current.x;
        const dy = event.clientY - current.y;
        if (!current.moved && Math.hypot(dx, dy) < PAN_THRESHOLD) return;
        current.moved = true;
        setPan(clampPanForScale({ x: current.origin.x + dx, y: current.origin.y + dy }, natural, scale, box));
      }}
      onPointerUp={(event) => {
        const current = press.current;
        press.current = null;
        if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
        if (current && !current.moved) toggleAt(fromCentre(event));
      }}
      onPointerCancel={() => {
        press.current = null;
      }}
    >
      {src ? (
        <img
          src={src}
          alt={alt}
          data-image-viewer-image=""
          draggable={!zoomed}
          onDragStart={(event) => {
            // The file leaves through the main process; the HTML drag would carry only a URL.
            event.preventDefault();
            if (!zoomed) onDragOut();
          }}
          onClick={(event) => {
            if (!zoomed) toggleAt(fromCentre(event));
          }}
          style={{
            width: natural.width * scale,
            height: natural.height * scale,
            transform: `translate(calc(-50% + ${pan.x}px), calc(-50% + ${pan.y}px))`,
            visibility: measured ? undefined : "hidden",
          }}
        />
      ) : (
        <div className="image-viewer-placeholder" role="img" aria-label={`${alt}, loading`} />
      )}
      {loadingOriginal ? (
        <div className="pointer-events-none absolute right-3 top-3 rounded-pill bg-popover px-2.5 py-1 text-mini text-secondary shadow-control">
          Loading full size…
        </div>
      ) : null}
    </div>
  );
}

/**
 * Interactive comparison stage for two images: draggable before/after split slider
 * or equal side-by-side panes, keyboard accessible via the slider handle.
 */
export function ViewerCompareStage({
  beforeSrc,
  afterSrc,
  beforeAlt,
  afterAlt,
  beforeLabel,
  afterLabel,
  mode,
  split,
  onSplitChange,
}: {
  beforeSrc: string;
  afterSrc: string;
  beforeAlt: string;
  afterAlt: string;
  beforeLabel: string;
  afterLabel: string;
  mode: ViewerCompareMode;
  split: number;
  onSplitChange(split: number): void;
}) {
  const stageRef = React.useRef<HTMLDivElement>(null);
  const dragging = React.useRef(false);
  const clamped = clampSplitPercent(split);

  const updateFromClientX = (clientX: number) => {
    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return;
    onSplitChange(clampSplitPercent(((clientX - rect.left) / rect.width) * 100));
  };

  if (mode === "side-by-side") {
    return (
      <div className="image-viewer-stage image-viewer-compare-side" data-compare-mode="side-by-side">
        <figure className="image-viewer-compare-pane">
          {beforeSrc ? (
            <img src={beforeSrc} alt={beforeAlt} data-compare-image="before" draggable={false} />
          ) : (
            <div className="image-viewer-placeholder" role="img" aria-label={`${beforeAlt}, loading`} />
          )}
          <figcaption className="image-viewer-compare-badge">{beforeLabel}</figcaption>
        </figure>
        <figure className="image-viewer-compare-pane">
          {afterSrc ? (
            <img src={afterSrc} alt={afterAlt} data-compare-image="after" draggable={false} />
          ) : (
            <div className="image-viewer-placeholder" role="img" aria-label={`${afterAlt}, loading`} />
          )}
          <figcaption className="image-viewer-compare-badge">{afterLabel}</figcaption>
        </figure>
      </div>
    );
  }

  return (
    <div
      ref={stageRef}
      className="image-viewer-stage image-viewer-compare-slider"
      data-compare-mode="slider"
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        dragging.current = true;
        event.currentTarget.setPointerCapture?.(event.pointerId);
        updateFromClientX(event.clientX);
      }}
      onPointerMove={(event) => {
        if (!dragging.current) return;
        updateFromClientX(event.clientX);
      }}
      onPointerUp={(event) => {
        dragging.current = false;
        if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
          event.currentTarget.releasePointerCapture(event.pointerId);
        }
      }}
      onPointerCancel={() => {
        dragging.current = false;
      }}
    >
      <div className="image-viewer-compare-layer">
        {afterSrc ? (
          <img src={afterSrc} alt={afterAlt} data-compare-image="after" draggable={false} />
        ) : (
          <div className="image-viewer-placeholder" role="img" aria-label={`${afterAlt}, loading`} />
        )}
      </div>
      <div
        className="image-viewer-compare-layer image-viewer-compare-overlay"
        style={{ clipPath: `inset(0 ${100 - clamped}% 0 0)` }}
      >
        {beforeSrc ? (
          <img src={beforeSrc} alt={beforeAlt} data-compare-image="before" draggable={false} />
        ) : (
          <div className="image-viewer-placeholder" role="img" aria-label={`${beforeAlt}, loading`} />
        )}
      </div>
      <span className="image-viewer-compare-badge image-viewer-compare-badge-left">{beforeLabel}</span>
      <span className="image-viewer-compare-badge image-viewer-compare-badge-right">{afterLabel}</span>
      <div
        role="slider"
        tabIndex={0}
        aria-label="Compare split position"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(clamped)}
        className="image-viewer-compare-divider"
        style={{ left: `${clamped}%` }}
        onKeyDown={(event) => {
          const step = event.shiftKey ? 10 : 2;
          if (event.key === "ArrowLeft") {
            event.preventDefault();
            event.stopPropagation();
            onSplitChange(clampSplitPercent(clamped - step));
          } else if (event.key === "ArrowRight") {
            event.preventDefault();
            event.stopPropagation();
            onSplitChange(clampSplitPercent(clamped + step));
          } else if (event.key === "Home") {
            event.preventDefault();
            event.stopPropagation();
            onSplitChange(0);
          } else if (event.key === "End") {
            event.preventDefault();
            event.stopPropagation();
            onSplitChange(100);
          }
        }}
      >
        <span className="image-viewer-compare-handle" aria-hidden="true">
          <GripVertical className="size-3.5" />
        </span>
      </div>
    </div>
  );
}
