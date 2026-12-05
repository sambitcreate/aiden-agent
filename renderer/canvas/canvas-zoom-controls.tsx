import { Map as MapIcon, Maximize, ZoomIn, ZoomOut } from "lucide-react";
import { Button } from "../components/ui";
import { CANVAS_COMMAND_SHORTCUTS } from "./canvas-keymap-core";
import { CANVAS_MAX_ZOOM, CANVAS_MIN_ZOOM, formatZoomPercent } from "./canvas-viewport-core";

export interface CanvasZoomControlsProps {
  zoom: number;
  minimapVisible: boolean;
  onZoomIn(): void;
  onZoomOut(): void;
  onResetZoom(): void;
  onFitView(): void;
  onToggleMinimap(): void;
}

const EPSILON = 1e-6;

export function CanvasZoomControls({
  zoom,
  minimapVisible,
  onZoomIn,
  onZoomOut,
  onResetZoom,
  onFitView,
  onToggleMinimap,
}: CanvasZoomControlsProps) {
  const percent = formatZoomPercent(zoom);
  // aria-disabled, not disabled: a disabled button drops keyboard focus at the zoom limits.
  const atMin = zoom <= CANVAS_MIN_ZOOM + EPSILON;
  const atMax = zoom >= CANVAS_MAX_ZOOM - EPSILON;
  const limitClass = "aria-disabled:pointer-events-none aria-disabled:opacity-45";
  return (
    <div
      role="toolbar"
      aria-label="Zoom"
      className="glass-surface squircle-control flex items-center gap-0.5 rounded-button p-1 shadow-control"
    >
      <Button
        variant="bar"
        size="small"
        iconOnly
        aria-label="Zoom out"
        aria-keyshortcuts={CANVAS_COMMAND_SHORTCUTS.zoomOut}
        aria-disabled={atMin}
        className={limitClass}
        onClick={atMin ? undefined : onZoomOut}
      >
        <ZoomOut />
      </Button>
      <Button
        variant="bar"
        size="small"
        aria-label={`Zoom ${percent}, reset to 100%`}
        aria-keyshortcuts={CANVAS_COMMAND_SHORTCUTS.zoomReset}
        className="min-w-12 px-2 text-small tabular-nums"
        onClick={onResetZoom}
      >
        {percent}
      </Button>
      <Button
        variant="bar"
        size="small"
        iconOnly
        aria-label="Zoom in"
        aria-keyshortcuts={CANVAS_COMMAND_SHORTCUTS.zoomIn}
        aria-disabled={atMax}
        className={limitClass}
        onClick={atMax ? undefined : onZoomIn}
      >
        <ZoomIn />
      </Button>
      <Button
        variant="bar"
        size="small"
        iconOnly
        aria-label="Fit to screen"
        aria-keyshortcuts={CANVAS_COMMAND_SHORTCUTS.fitView}
        onClick={onFitView}
      >
        <Maximize />
      </Button>
      <Button
        variant="bar"
        size="small"
        iconOnly
        aria-label="Overview map"
        aria-pressed={minimapVisible}
        aria-keyshortcuts={CANVAS_COMMAND_SHORTCUTS.toggleMinimap}
        onClick={onToggleMinimap}
      >
        <MapIcon />
      </Button>
    </div>
  );
}
