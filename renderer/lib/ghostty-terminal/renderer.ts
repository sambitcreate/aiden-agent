import {
  GHOSTTY_CELL_WIDE,
  ghosttyColorsEqual,
  type GhosttyCell,
  type GhosttyColor,
  type GhosttySnapshot,
} from "./core";

export interface GhosttyCellMetrics {
  readonly width: number;
  readonly height: number;
  readonly baseline: number;
}

export interface GhosttyCellRange {
  readonly start: { readonly x: number; readonly y: number };
  readonly end: { readonly x: number; readonly y: number };
}

const DEFAULT_SELECTION_BACKGROUND = "rgba(72, 122, 191, 0.35)";
const POWERLINE_SOLID_RIGHT = "\ue0b0";
const POWERLINE_SOLID_LEFT = "\ue0b2";

function cssColor(color: GhosttyColor): string {
  return `rgb(${color.r}, ${color.g}, ${color.b})`;
}

function sameTextStyle(left: GhosttyCell, right: GhosttyCell): boolean {
  // Selection deliberately does not participate: it only tints the background
  // overlay, and splitting a text run at a selection boundary visibly shifts
  // glyph spacing whenever the face's true advance differs from the cell width.
  return (
    ghosttyColorsEqual(left.foreground, right.foreground) &&
    left.bold === right.bold &&
    left.italic === right.italic &&
    left.invisible === right.invisible
  );
}

function isSolidPowerlineSeparator(text: string): boolean {
  return text === POWERLINE_SOLID_RIGHT || text === POWERLINE_SOLID_LEFT;
}

// Fallback fonts inset or scale these private-use glyphs, leaving a gap where
// the separator should meet the next cell. Fill the triangle from the cell's
// own edges instead, as native terminals do.
function fillSolidPowerlineSeparator(
  context: Pick<CanvasRenderingContext2D, "beginPath" | "moveTo" | "lineTo" | "closePath" | "fill">,
  text: string,
  left: number,
  top: number,
  metrics: Pick<GhosttyCellMetrics, "width" | "height">,
): void {
  const right = left + metrics.width;
  const [base, point] = text === POWERLINE_SOLID_RIGHT ? [left, right] : [right, left];
  context.beginPath();
  context.moveTo(base, top);
  context.lineTo(point, top + metrics.height / 2);
  context.lineTo(base, top + metrics.height);
  context.closePath();
  context.fill();
}

export function ghosttyTextRunEnd(
  cells: readonly GhosttyCell[],
  start: number,
  sameStyle: (cell: GhosttyCell) => boolean,
): number {
  let end = start + 1;
  while (end < cells.length) {
    const next = cells[end];
    if (!next) break;
    if (next.wide === GHOSTTY_CELL_WIDE.spacerTail) {
      end += 1;
      continue;
    }
    if (next.text.length === 0 || isSolidPowerlineSeparator(next.text) || !sameStyle(next)) break;
    end += 1;
  }
  return end;
}

interface CachedFontTuple {
  readonly fontSize: number;
  readonly fontFamily: string;
  readonly regular: string;
  readonly bold: string;
  readonly italic: string;
  readonly boldItalic: string;
}

let cachedFontTuple: CachedFontTuple | null = null;

function getFontTuple(fontSize: number, fontFamily: string): CachedFontTuple {
  if (
    cachedFontTuple !== null &&
    cachedFontTuple.fontSize === fontSize &&
    cachedFontTuple.fontFamily === fontFamily
  ) {
    return cachedFontTuple;
  }
  cachedFontTuple = {
    fontSize,
    fontFamily,
    regular: `normal 400 ${fontSize}px ${fontFamily}`,
    bold: `normal 700 ${fontSize}px ${fontFamily}`,
    italic: `italic 400 ${fontSize}px ${fontFamily}`,
    boldItalic: `italic 700 ${fontSize}px ${fontFamily}`,
  };
  return cachedFontTuple;
}

function fontForCell(cell: GhosttyCell, fonts: CachedFontTuple): string {
  if (cell.italic) {
    return cell.bold ? fonts.boldItalic : fonts.italic;
  }
  return cell.bold ? fonts.bold : fonts.regular;
}

function findTextRunEnd(cells: readonly GhosttyCell[], start: number, first: GhosttyCell): number {
  let end = start + 1;
  while (end < cells.length) {
    const next = cells[end];
    if (!next) break;
    if (next.wide === GHOSTTY_CELL_WIDE.spacerTail) {
      end += 1;
      continue;
    }
    if (
      next.text.length === 0 ||
      isSolidPowerlineSeparator(next.text) ||
      !sameTextStyle(next, first)
    ) {
      break;
    }
    end += 1;
  }
  return end;
}

export function measureGhosttyCell(
  context: CanvasRenderingContext2D,
  fontSize: number,
  fontFamily: string,
): GhosttyCellMetrics {
  context.font = getFontTuple(fontSize, fontFamily).regular;
  const widthMeasurement = context.measureText("M");
  const verticalMeasurement = context.measureText("Mg");
  const ascent = verticalMeasurement.actualBoundingBoxAscent || fontSize;
  const descent = verticalMeasurement.actualBoundingBoxDescent;
  const glyphHeight = ascent + descent;
  const height = Math.max(1, Math.round(fontSize * 1.35), Math.ceil(glyphHeight));
  return {
    width: Math.max(1, widthMeasurement.width),
    height,
    baseline: Math.round((height - glyphHeight) / 2 + ascent),
  };
}

export function terminalGridSize(
  width: number,
  height: number,
  metrics: GhosttyCellMetrics,
  padding: number,
): { cols: number; rows: number } {
  return {
    cols: Math.max(1, Math.floor((width - padding * 2) / metrics.width)),
    rows: Math.max(1, Math.floor((height - padding * 2) / metrics.height)),
  };
}

export function renderGhosttySnapshot(options: {
  readonly context: CanvasRenderingContext2D;
  readonly snapshot: GhosttySnapshot;
  readonly metrics: GhosttyCellMetrics;
  readonly fontSize: number;
  readonly fontFamily: string;
  readonly padding: number;
  readonly forceFull: boolean;
  readonly cursorOn: boolean;
  readonly previousCursorY?: number | null;
  readonly focused?: boolean;
  readonly selectionBackground?: string;
  readonly hoveredLinkRange?: GhosttyCellRange | null;
  /** Additional dirty rows (e.g. hover/selection updates) to redraw without forceFull. */
  readonly extraDirtyRows?: ReadonlySet<number>;
  /** Vertical origin of row 0; defaults to the horizontal padding. */
  readonly originY?: number;
}): void {
  const {
    context,
    snapshot,
    metrics,
    fontSize,
    fontFamily,
    padding,
    forceFull,
    cursorOn,
    previousCursorY,
    extraDirtyRows,
  } = options;
  const focused = options.focused ?? true;
  const selectionBackground = options.selectionBackground ?? DEFAULT_SELECTION_BACKGROUND;
  const hoveredLinkRange = options.hoveredLinkRange ?? null;
  const originY = options.originY ?? padding;
  const fonts = getFontTuple(fontSize, fontFamily);
  const bgCss = cssColor(snapshot.background);
  const rowsToDraw = forceFull
    ? Array.from({ length: snapshot.rows }, (_, index) => index)
    : [...snapshot.dirtyRows];
  if (!forceFull && extraDirtyRows && extraDirtyRows.size > 0) {
    for (const rowIndex of extraDirtyRows) {
      if (rowIndex >= 0 && rowIndex < snapshot.rows && !rowsToDraw.includes(rowIndex)) {
        rowsToDraw.push(rowIndex);
      }
    }
  }
  if (
    previousCursorY !== null &&
    previousCursorY !== undefined &&
    previousCursorY >= 0 &&
    !rowsToDraw.includes(previousCursorY)
  ) {
    rowsToDraw.push(previousCursorY);
  }
  if (snapshot.cursorVisible && snapshot.cursorY >= 0 && !rowsToDraw.includes(snapshot.cursorY)) {
    rowsToDraw.push(snapshot.cursorY);
  }

  let currentFont: string | null = null;
  let currentFillStyle: string | null = null;
  const setFont = (next: string): void => {
    if (currentFont !== next) {
      context.font = next;
      currentFont = next;
    }
  };
  const setFillStyle = (next: string): void => {
    if (currentFillStyle !== next) {
      context.fillStyle = next;
      currentFillStyle = next;
    }
  };

  let lastColorR = -1;
  let lastColorG = -1;
  let lastColorB = -1;
  let lastColorCss = "";
  const colorCss = (color: GhosttyColor): string => {
    if (color.r === lastColorR && color.g === lastColorG && color.b === lastColorB) {
      return lastColorCss;
    }
    lastColorR = color.r;
    lastColorG = color.g;
    lastColorB = color.b;
    lastColorCss = cssColor(color);
    return lastColorCss;
  };

  if (forceFull) {
    context.save();
    context.resetTransform();
    context.fillStyle = bgCss;
    context.fillRect(0, 0, context.canvas.width, context.canvas.height);
    context.restore();
  }

  context.textBaseline = "alphabetic";
  if (rowsToDraw.length > 0) {
    // Establish baseline font/fill outside the per-row save/restore so subsequent
    // rows inherit them without repeating assignments on every frame.
    setFillStyle(bgCss);
    setFont(fonts.regular);
  }

  const rowWidth = snapshot.cols * metrics.width;
  for (const rowIndex of rowsToDraw) {
    const row = snapshot.rowData[rowIndex];
    if (!row) continue;
    const top = originY + rowIndex * metrics.height;

    const rowSavedFont: string | null = currentFont;
    const rowSavedFillStyle: string | null = currentFillStyle;
    context.save();
    context.beginPath();
    context.rect(padding, top, rowWidth, metrics.height);
    context.clip();

    setFillStyle(bgCss);
    context.fillRect(padding, top, rowWidth, metrics.height);

    let backgroundStart = 0;
    while (backgroundStart < row.cells.length) {
      const first = row.cells[backgroundStart];
      if (!first) break;
      let backgroundEnd = backgroundStart + 1;
      while (backgroundEnd < row.cells.length) {
        const next = row.cells[backgroundEnd];
        if (
          !next ||
          next.selected !== first.selected ||
          !ghosttyColorsEqual(next.background, first.background)
        ) {
          break;
        }
        backgroundEnd += 1;
      }
      if (first.selected || !ghosttyColorsEqual(first.background, snapshot.background)) {
        const left = padding + backgroundStart * metrics.width;
        const width = (backgroundEnd - backgroundStart) * metrics.width;
        if (!ghosttyColorsEqual(first.background, snapshot.background)) {
          setFillStyle(colorCss(first.background));
          context.fillRect(left, top, width, metrics.height);
        }
        if (first.selected) {
          setFillStyle(selectionBackground);
          context.fillRect(left, top, width, metrics.height);
        }
      }
      backgroundStart = backgroundEnd;
    }

    let runStart = 0;
    while (runStart < row.cells.length) {
      const first = row.cells[runStart];
      if (!first) break;
      if (first.text.length === 0) {
        runStart += 1;
        continue;
      }
      if (isSolidPowerlineSeparator(first.text)) {
        if (!first.invisible) {
          setFillStyle(colorCss(first.foreground));
          fillSolidPowerlineSeparator(
            context,
            first.text,
            padding + runStart * metrics.width,
            top,
            metrics,
          );
        }
        runStart += 1;
        continue;
      }
      const runEnd = findTextRunEnd(row.cells, runStart, first);
      if (!first.invisible) {
        let text = "";
        let hasNonSpace = false;
        let sawNonAscii = false;
        let needsRunClip = false;
        for (let i = runStart; i < runEnd; i += 1) {
          const cell = row.cells[i];
          if (!cell) continue;
          if (cell.wide !== GHOSTTY_CELL_WIDE.narrow) {
            needsRunClip = true;
          }
          const cellText = cell.text;
          if (cellText.length === 0) continue;
          text = text.length === 0 ? cellText : `${text}${cellText}`;
          for (let j = 0; j < cellText.length; j += 1) {
            const code = cellText.charCodeAt(j);
            if (code > 0x7f) {
              needsRunClip = true;
              sawNonAscii = true;
            } else if (!hasNonSpace && code !== 0x20 && (code < 0x09 || code > 0x0d)) {
              hasNonSpace = true;
            }
          }
        }
        if (hasNonSpace || (sawNonAscii && text.trim().length > 0)) {
          setFont(fontForCell(first, fonts));
          setFillStyle(colorCss(first.foreground));
          const runLeft = padding + runStart * metrics.width;
          const runWidth = (runEnd - runStart) * metrics.width;
          if (needsRunClip) {
            context.save();
            context.beginPath();
            context.rect(runLeft, top, runWidth, metrics.height);
            context.clip();
            context.fillText(text, runLeft, top + metrics.baseline, runWidth);
            context.restore();
          } else {
            context.fillText(text, runLeft, top + metrics.baseline, runWidth);
          }
        }
      }
      runStart = runEnd;
    }

    for (let column = 0; column < row.cells.length; column += 1) {
      const cell = row.cells[column];
      const hoveredLink =
        hoveredLinkRange !== null &&
        rowIndex >= hoveredLinkRange.start.y &&
        rowIndex <= hoveredLinkRange.end.y &&
        (rowIndex > hoveredLinkRange.start.y || column >= hoveredLinkRange.start.x) &&
        (rowIndex < hoveredLinkRange.end.y || column <= hoveredLinkRange.end.x);
      if (!cell || (!cell.underline && !cell.strikethrough && !cell.overline && !hoveredLink)) {
        continue;
      }
      setFillStyle(colorCss(cell.foreground));
      const left = padding + column * metrics.width;
      if (cell.underline || hoveredLink) {
        context.fillRect(left, top + metrics.height - 2, metrics.width, 1);
      }
      if (cell.strikethrough) {
        context.fillRect(left, top + Math.floor(metrics.height * 0.55), metrics.width, 1);
      }
      if (cell.overline) context.fillRect(left, top + 1, metrics.width, 1);
    }

    context.restore();
    currentFont = rowSavedFont;
    currentFillStyle = rowSavedFillStyle;
  }

  if (cursorOn && snapshot.cursorVisible && snapshot.cursorX >= 0 && snapshot.cursorY >= 0) {
    const left = padding + snapshot.cursorX * metrics.width;
    const top = originY + snapshot.cursorY * metrics.height;
    const cursorCss = colorCss(snapshot.cursor);
    setFillStyle(cursorCss);
    if (!focused) {
      // An unfocused terminal draws a hollow cursor so the active pane is obvious.
      context.strokeStyle = cursorCss;
      context.strokeRect(left + 0.5, top + 0.5, metrics.width - 1, metrics.height - 1);
    } else if (snapshot.cursorStyle === 0) {
      context.fillRect(left, top, 2, metrics.height);
    } else if (snapshot.cursorStyle === 2) {
      context.fillRect(left, top + metrics.height - 2, metrics.width, 2);
    } else if (snapshot.cursorStyle === 3) {
      context.strokeStyle = cursorCss;
      context.strokeRect(left + 0.5, top + 0.5, metrics.width - 1, metrics.height - 1);
    } else {
      context.fillRect(left, top, metrics.width, metrics.height);
      const cell = snapshot.rowData[snapshot.cursorY]?.cells[snapshot.cursorX];
      if (cell?.text) {
        setFillStyle(bgCss);
        if (isSolidPowerlineSeparator(cell.text)) {
          fillSolidPowerlineSeparator(context, cell.text, left, top, metrics);
        } else {
          setFont(fontForCell(cell, fonts));
          context.fillText(cell.text, left, top + metrics.baseline, metrics.width);
        }
      }
    }
  }
}
