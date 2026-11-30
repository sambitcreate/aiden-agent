// Electron-free stroke model, serialization, and Canvas 2D renderer for Annotation nodes.
import { IMAGE_WORKFLOW_LIMITS, type AnnotationMode } from "../../shared/images/schema";

export type AnnotationTool = "brush" | "arrow" | "rect" | "text";

export interface AnnotationPoint {
  x: number;
  y: number;
}

export type AnnotationStroke =
  | {
      kind: "brush";
      color: string;
      width: number;
      points: AnnotationPoint[];
    }
  | {
      kind: "arrow";
      color: string;
      width: number;
      start: AnnotationPoint;
      end: AnnotationPoint;
    }
  | {
      kind: "rect";
      color: string;
      width: number;
      start: AnnotationPoint;
      end: AnnotationPoint;
    }
  | {
      kind: "text";
      color: string;
      width: number;
      at: AnnotationPoint;
      text: string;
    };

export interface AnnotationSwatch {
  id: string;
  label: string;
  hex: string;
}

export const ANNOTATION_SWATCHES: readonly AnnotationSwatch[] = Object.freeze([
  { id: "red", label: "Red", hex: "#ef4444" },
  { id: "blue", label: "Blue", hex: "#2563eb" },
  { id: "green", label: "Green", hex: "#16a34a" },
  { id: "amber", label: "Amber", hex: "#f59e0b" },
  { id: "white", label: "White", hex: "#ffffff" },
  { id: "ink", label: "Black", hex: "#111827" },
]);

export const ANNOTATION_STROKE_WIDTHS = [3, 6, 12, 22] as const;

export const DEFAULT_ANNOTATION_CANVAS_SIZE = Object.freeze({ width: 768, height: 512 });

const MASK_FILL_COLOR = "rgba(255, 255, 255, 0.85)";

function isPoint(value: unknown): value is AnnotationPoint {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as AnnotationPoint).x === "number" &&
    typeof (value as AnnotationPoint).y === "number" &&
    Number.isFinite((value as AnnotationPoint).x) &&
    Number.isFinite((value as AnnotationPoint).y)
  );
}

/** Parses persisted `strokesJson` leniently, dropping malformed entries without throwing. */
export function parseAnnotationStrokes(raw: string | undefined): AnnotationStroke[] {
  if (!raw || raw.trim().length === 0) return [];
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    const strokes: AnnotationStroke[] = [];
    for (const entry of parsed) {
      if (!entry || typeof entry !== "object") continue;
      const record = entry as Record<string, unknown>;
      const color = typeof record.color === "string" && record.color.length > 0 ? record.color : "#ef4444";
      const width =
        typeof record.width === "number" && Number.isFinite(record.width)
          ? Math.max(1, Math.min(64, record.width))
          : 6;
      if (record.kind === "brush" && Array.isArray(record.points)) {
        const points = record.points.filter(isPoint);
        if (points.length > 0) strokes.push({ kind: "brush", color, width, points });
      } else if (record.kind === "arrow" && isPoint(record.start) && isPoint(record.end)) {
        strokes.push({ kind: "arrow", color, width, start: record.start, end: record.end });
      } else if (record.kind === "rect" && isPoint(record.start) && isPoint(record.end)) {
        strokes.push({ kind: "rect", color, width, start: record.start, end: record.end });
      } else if (record.kind === "text" && isPoint(record.at) && typeof record.text === "string" && record.text.trim()) {
        strokes.push({ kind: "text", color, width, at: record.at, text: record.text.slice(0, 200) });
      }
    }
    return strokes;
  } catch {
    return [];
  }
}

const encoder = new TextEncoder();

/** Serializes strokes while staying strictly inside the schema's 256 KiB strokesJson bound. */
export function serializeAnnotationStrokes(strokes: readonly AnnotationStroke[]): string {
  if (strokes.length === 0) return "[]";
  const maxBytes = IMAGE_WORKFLOW_LIMITS.maxStrokesJsonBytes;
  const full = JSON.stringify(strokes);
  if (encoder.encode(full).byteLength <= maxBytes) return full;
  // Drop oldest strokes if the serialized payload exceeds 256 KiB.
  const copy = [...strokes];
  while (copy.length > 1) {
    copy.shift();
    const candidate = JSON.stringify(copy);
    if (encoder.encode(candidate).byteLength <= maxBytes) return candidate;
  }
  return "[]";
}

export function drawAnnotationStroke(
  ctx: CanvasRenderingContext2D,
  stroke: AnnotationStroke,
  mode: AnnotationMode,
): void {
  const strokeColor = mode === "mask" ? MASK_FILL_COLOR : stroke.color;
  ctx.save();
  ctx.strokeStyle = strokeColor;
  ctx.fillStyle = strokeColor;
  ctx.lineWidth = stroke.width;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";

  switch (stroke.kind) {
    case "brush": {
      const [first, ...rest] = stroke.points;
      if (!first) break;
      ctx.beginPath();
      ctx.moveTo(first.x, first.y);
      if (rest.length === 0) {
        ctx.arc(first.x, first.y, stroke.width / 2, 0, Math.PI * 2);
        ctx.fill();
      } else {
        for (const point of rest) ctx.lineTo(point.x, point.y);
        ctx.stroke();
      }
      break;
    }
    case "arrow": {
      const { start, end } = stroke;
      ctx.beginPath();
      ctx.moveTo(start.x, start.y);
      ctx.lineTo(end.x, end.y);
      ctx.stroke();

      const angle = Math.atan2(end.y - start.y, end.x - start.x);
      const headLength = Math.max(12, stroke.width * 3.2);
      ctx.beginPath();
      ctx.moveTo(end.x, end.y);
      ctx.lineTo(end.x - headLength * Math.cos(angle - Math.PI / 6), end.y - headLength * Math.sin(angle - Math.PI / 6));
      ctx.moveTo(end.x, end.y);
      ctx.lineTo(end.x - headLength * Math.cos(angle + Math.PI / 6), end.y - headLength * Math.sin(angle + Math.PI / 6));
      ctx.stroke();
      break;
    }
    case "rect": {
      const x = Math.min(stroke.start.x, stroke.end.x);
      const y = Math.min(stroke.start.y, stroke.end.y);
      const w = Math.abs(stroke.end.x - stroke.start.x);
      const h = Math.abs(stroke.end.y - stroke.start.y);
      if (mode === "mask") {
        ctx.fillRect(x, y, w, h);
      } else {
        ctx.strokeRect(x, y, w, h);
      }
      break;
    }
    case "text": {
      const fontSize = Math.max(16, stroke.width * 3.2);
      ctx.font = `600 ${fontSize}px -apple-system, BlinkMacSystemFont, system-ui, sans-serif`;
      ctx.textBaseline = "top";
      if (mode === "annotate") {
        // Subtle halo for readability over bright or dark regions.
        ctx.lineWidth = Math.max(2, fontSize * 0.14);
        ctx.strokeStyle = stroke.color === "#111827" ? "rgba(255, 255, 255, 0.85)" : "rgba(0, 0, 0, 0.65)";
        ctx.strokeText(stroke.text, stroke.at.x, stroke.at.y);
      }
      ctx.fillText(stroke.text, stroke.at.x, stroke.at.y);
      break;
    }
  }
  ctx.restore();
}

export function renderAnnotationCanvas(
  ctx: CanvasRenderingContext2D,
  size: { width: number; height: number },
  strokes: readonly AnnotationStroke[],
  mode: AnnotationMode,
  background: CanvasImageSource | null,
): void {
  ctx.clearRect(0, 0, size.width, size.height);
  if (background) {
    ctx.drawImage(background, 0, 0, size.width, size.height);
  } else {
    ctx.fillStyle = mode === "mask" ? "#111827" : "#f4f5f7";
    ctx.fillRect(0, 0, size.width, size.height);
  }
  if (mode === "mask" && strokes.length > 0 && background) {
    // Slightly dim unmasked regions so white mask strokes pop clearly for both preview and vision models.
    ctx.save();
    ctx.fillStyle = "rgba(0, 0, 0, 0.28)";
    ctx.fillRect(0, 0, size.width, size.height);
    ctx.restore();
  }
  for (const stroke of strokes) {
    drawAnnotationStroke(ctx, stroke, mode);
  }
}

export function fitAnnotationCanvasDimensions(
  naturalWidth: number,
  naturalHeight: number,
  maxEdge = 1024,
): { width: number; height: number } {
  if (!Number.isFinite(naturalWidth) || !Number.isFinite(naturalHeight) || naturalWidth <= 0 || naturalHeight <= 0) {
    return { ...DEFAULT_ANNOTATION_CANVAS_SIZE };
  }
  const scale = Math.min(1, maxEdge / Math.max(naturalWidth, naturalHeight));
  return {
    width: Math.max(64, Math.round(naturalWidth * scale)),
    height: Math.max(64, Math.round(naturalHeight * scale)),
  };
}
