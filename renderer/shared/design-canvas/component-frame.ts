// Component card frames (design mode v2 Phase 6a, S391, S396): the pure rules
// shared by the renderer, main and canvas tools. A component frame names an
// app root, a `*.canvas.{tsx,jsx}` file, and an uppercase named export; main
// constructs `/__aiden/card?file=...&export=...` on the running board origin.

import {
  DESIGN_FRAME_HEADER_PX,
  appFrameBox,
  fitAppScale,
  isAppRoot,
  isAppRoute,
  roundAppScale,
  type AppResizeSide,
} from "./app-frame.js";
import { isComponentCanvasFile, isComponentExportName } from "./component-card-id.js";

export { isComponentCanvasFile, isComponentExportName };

export const COMPONENT_FRAME_LIMITS = {
  fileChars: 256,
  exportChars: 64,
  cardKeyChars: 600,
  minWidth: 120,
  minHeight: 80,
  maxViewport: 4000,
  minScale: 0.05,
  maxScale: 2,
  defaultWidth: 400,
  defaultHeight: 240,
  defaultScale: 1,
  maxPlacePerCall: 24,
} as const;

export const COMPONENT_DEFAULT_VIEWPORT = {
  width: COMPONENT_FRAME_LIMITS.defaultWidth,
  height: COMPONENT_FRAME_LIMITS.defaultHeight,
} as const;

export const COMPONENT_SIZE_PRESETS = [
  { id: "compact", label: "Compact", width: 280, height: 160 },
  { id: "card", label: "Card", width: 400, height: 240 },
  { id: "wide", label: "Wide", width: 640, height: 320 },
  { id: "mobile", label: "Mobile", width: 390, height: 600 },
] as const;

const CARD_PATH_PREFIX = "/__aiden/card?";

/** One component card key as `removedComponentCards` and `undoneCards` store it. */
export function componentCardKey(
  appRoot: string,
  componentFile: string,
  exportName: string,
): string {
  return `${appRoot}\u0000${componentFile}\u0000${exportName}`;
}

/** An app root, canvas file, and export name joined by NUL, each valid, at most 600 characters. */
export function isComponentCardKey(value: unknown): value is string {
  if (typeof value !== "string" || value.length > COMPONENT_FRAME_LIMITS.cardKeyChars) return false;
  const parts = value.split("\u0000");
  if (parts.length !== 3) return false;
  const [appRoot, componentFile, exportName] = parts as [string, string, string];
  return (
    isAppRoot(appRoot) && isComponentCanvasFile(componentFile) && isComponentExportName(exportName)
  );
}

/** The board server's per-card mount path: `/__aiden/card?file=<enc>&export=<enc>`. */
export function componentCardPath(componentFile: string, exportName: string): string {
  return `${CARD_PATH_PREFIX}file=${encodeURIComponent(componentFile)}&export=${encodeURIComponent(exportName)}`;
}

/** Validates a `/__aiden/card?file=...&export=...` path returned by main at mount time. */
export function isComponentCardPath(value: unknown): value is string {
  if (typeof value !== "string" || !value.startsWith(CARD_PATH_PREFIX) || !isAppRoute(value))
    return false;
  try {
    const parsed = new URL(value, "http://x.invalid");
    if (parsed.pathname !== "/__aiden/card") return false;
    const keys = [...parsed.searchParams.keys()];
    if (keys.length !== 2 || !parsed.searchParams.has("file") || !parsed.searchParams.has("export"))
      return false;
    return (
      isComponentCanvasFile(parsed.searchParams.get("file")) &&
      isComponentExportName(parsed.searchParams.get("export"))
    );
  } catch {
    return false;
  }
}

export function isComponentViewportWidth(value: unknown): value is number {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= COMPONENT_FRAME_LIMITS.minWidth &&
    value <= COMPONENT_FRAME_LIMITS.maxViewport
  );
}

export function isComponentViewportHeight(value: unknown): value is number {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= COMPONENT_FRAME_LIMITS.minHeight &&
    value <= COMPONENT_FRAME_LIMITS.maxViewport
  );
}

/** The component card's canvas box: viewport × scale, rounded, plus the 36 px title row (S62). */
export function componentFrameBox(
  viewport: { width: number; height: number },
  scale: number,
): { w: number; h: number } {
  return appFrameBox(viewport, scale);
}

/** A component card's scale after a corner resize to `w` × `h`. */
export function componentResizeScale(
  viewport: { width: number; height: number } | undefined,
  w: number | undefined,
  h: number | undefined,
  maxSize: number,
): number {
  const shown = viewport ?? COMPONENT_DEFAULT_VIEWPORT;
  const raw =
    w !== undefined ? w / shown.width : ((h ?? 0) - DESIGN_FRAME_HEADER_PX) / shown.height;
  const scale = Math.min(
    COMPONENT_FRAME_LIMITS.maxScale,
    Math.max(COMPONENT_FRAME_LIMITS.minScale, roundAppScale(raw)),
  );
  return fitAppScale(shown, scale, maxSize);
}

function largestSide(scale: number, room: number, min: number, limit: number): number {
  let side = Math.min(limit, Math.floor(room / scale));
  while (side > min && Math.round(side * scale) > room) side -= 1;
  return Math.max(min, side);
}

function viewportSide(raw: number, scale: number, room: number, min: number): number {
  const rounded = Number.isFinite(raw) ? Math.round(raw) : min;
  return Math.min(
    largestSide(scale, room, min, COMPONENT_FRAME_LIMITS.maxViewport),
    Math.max(min, rounded),
  );
}

/** A component card after an edge drag: reflows viewport clamped to 120×80..4000×4000. */
export function componentEdgeResize(
  frame: {
    x: number;
    y: number;
    w: number;
    h: number;
    viewport?: { width: number; height: number };
    scale?: number;
  },
  side: AppResizeSide,
  drag: { x?: number; y?: number; w?: number; h?: number },
  maxSize: number,
): { x: number; y: number; w: number; h: number; viewport: { width: number; height: number } } {
  const scale = frame.scale ?? COMPONENT_FRAME_LIMITS.defaultScale;
  const own = frame.viewport ?? COMPONENT_DEFAULT_VIEWPORT;
  const viewport =
    side === "left" || side === "right"
      ? {
          width: viewportSide(
            (drag.w ?? frame.w) / scale,
            scale,
            maxSize,
            COMPONENT_FRAME_LIMITS.minWidth,
          ),
          height: own.height,
        }
      : {
          width: own.width,
          height: viewportSide(
            ((drag.h ?? frame.h) - DESIGN_FRAME_HEADER_PX) / scale,
            scale,
            maxSize - DESIGN_FRAME_HEADER_PX,
            COMPONENT_FRAME_LIMITS.minHeight,
          ),
        };
  const box = appFrameBox(viewport, scale);
  return {
    x: side === "left" ? frame.x + frame.w - box.w : frame.x,
    y: side === "top" ? frame.y + frame.h - box.h : frame.y,
    ...box,
    viewport,
  };
}

/** The xyflow edge resize bounds for a component card. */
export function componentEdgeBounds(
  scale: number,
  minSize: number,
  maxSize: number,
): { minWidth: number; maxWidth: number; minHeight: number; maxHeight: number } {
  const minW = Math.round(COMPONENT_FRAME_LIMITS.minWidth * scale);
  const minH = Math.round(COMPONENT_FRAME_LIMITS.minHeight * scale);
  const max = Math.round(COMPONENT_FRAME_LIMITS.maxViewport * scale);
  return {
    minWidth: Math.max(minSize, minW),
    maxWidth: Math.min(maxSize, max),
    minHeight: Math.max(minSize, minH + DESIGN_FRAME_HEADER_PX),
    maxHeight: Math.min(maxSize, max + DESIGN_FRAME_HEADER_PX),
  };
}

/** A component card switched to another viewport preset, keeping its scale if it fits `maxSize`. */
export function withComponentViewport(
  frame: { viewport?: { width: number; height: number }; scale?: number },
  viewport: { width: number; height: number },
  maxSize: number,
): { viewport: { width: number; height: number }; scale: number; w: number; h: number } {
  const scale = fitAppScale(viewport, frame.scale ?? COMPONENT_FRAME_LIMITS.defaultScale, maxSize);
  return {
    viewport: { width: viewport.width, height: viewport.height },
    scale,
    ...appFrameBox(viewport, scale),
  };
}

/** 6c (S443, S444): shared error codes for offscreen component card snapshots. */
export type ComponentSnapshotError =
  | "live-off"
  | "app-not-running"
  | "too-large"
  | "superseded"
  | "canceled"
  | "timeout"
  | "failed"
  | "unavailable";

/** 6c (S443, S444): IPC result union shared by main's snapshot queue, handler, and renderer IPC. */
export type ComponentSnapshotResult =
  | {
      dataUrl: string;
      origin: string;
      viewport: { width: number; height: number };
      appScheme: "light" | "dark";
      frameDark: boolean;
      width: number;
      height: number;
      bytes: number;
    }
  | { error: ComponentSnapshotError };
