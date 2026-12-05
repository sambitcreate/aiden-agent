// The workspace design canvas document (version 3) and its parser.
//
// Pure on purpose: the renderer, main and the CLI bundle all import it, so it
// must not touch Node. Every reader goes through `parseDesignCanvas`, which
// clamps boxes, drops frames it cannot trust and reports how many it dropped.
// One document is shared by every chat of a workspace, so it holds no view
// state: which page a chat looks at, and where, lives in `view.ts`. Earlier
// versions are refused; there is no migration before 1.0.

import { isRecord } from "../../../main/shared/guards.js";
import { syncConnectors } from "./connectors.js";
import {
  parseDesignTweakValues,
  parseDesignTweakVersions,
  type DesignTweakValues,
  type DesignTweakVersion,
} from "./tweaks.js";
import { clippedUnicode } from "../unicode-prefix.js";
import { canMarkReadyForDev, parseReadyForDev, type DesignReadyForDev } from "./ready-for-dev.js";
export { canMarkReadyForDev, type DesignReadyForDev };
import {
  canKeepMeasures,
  DESIGN_MEASURE_LIMITS,
  parseDesignMeasureList,
  type DesignMeasure,
} from "./measures.js";
import {
  APP_FRAME_LIMITS,
  appFrameBox,
  appRouteFrom,
  fitAppScale,
  isAppRoot,
  isAppScale,
  isAppViewportSide,
} from "./app-frame.js";
import {
  COMPONENT_FRAME_LIMITS,
  componentCardKey,
  isComponentCanvasFile,
  isComponentCardKey,
  isComponentExportName,
  isComponentViewportHeight,
  isComponentViewportWidth,
} from "./component-frame.js";

export type DesignFrameKind =
  | "file"
  | "artifact"
  | "image"
  | "note"
  | "group"
  | "text"
  | "shape"
  | "connector"
  | "stroke"
  | "frame"
  | "app"
  | "styles"
  | "component";
export type DesignWidth = 390 | 768 | 1280 | 1440;

/** The fixed colours a drawn item can use; each follows the theme (`designColorVar`). */
export type DesignColor =
  | "ink"
  | "gray"
  | "blue"
  | "green"
  | "yellow"
  | "red"
  | "purple"
  | "teal"
  | "pink";
export const DESIGN_COLORS = [
  "ink",
  "gray",
  "blue",
  "green",
  "yellow",
  "red",
  "purple",
  "teal",
  "pink",
] as const satisfies readonly DesignColor[];

export type DesignShapeKind = "rect" | "oval";
/** How a page prints: reflowed to the paper (flow), or laid out at its design width and scaled to fit (fixed). */
export type DesignPrintMode = "flow" | "fixed";
export type DesignPaper = "letter" | "a4";
/** A layout guide drawn over a page, artifact or artboard: equal columns, or a square grid, in design pixels. */
export type DesignGuide = "columns-4" | "columns-8" | "columns-12" | "grid-8";
export const DESIGN_GUIDES = [
  "columns-4",
  "columns-8",
  "columns-12",
  "grid-8",
] as const satisfies readonly DesignGuide[];
export type DesignTextSize = "small" | "medium" | "large";
export type DesignSide = "top" | "right" | "bottom" | "left";

/**
 * One end of an arrow or line. `x` and `y` are where it is, in canvas units.
 * An end on a frame also names the frame (and, optionally, the side it
 * leaves from); it follows the frame, and `x`/`y` keep its last place so the
 * end stays put if the frame goes.
 */
export type DesignConnectorEnd = { x: number; y: number; frameId?: string; side?: DesignSide };

export type DesignFrame = {
  id: string;
  kind: DesignFrameKind;
  title: string;
  x: number;
  y: number;
  w: number;
  h: number;
  groupId?: string;
  designWidth?: DesignWidth;
  /** file, image: workspace-relative. */
  path?: string;
  /** artifact. */
  mediaId?: string;
  /** artifact: the chat that made it, whose media it loads. */
  chatId?: string;
  /** note and text: the Markdown subset in rich-text.ts; a shape's label: plain words. */
  text?: string;
  /** text and note: how large its type is (medium for text and small for a note when left out). */
  size?: DesignTextSize;
  /** shape. */
  shape?: DesignShapeKind;
  /** shape: its fill (none when left out); note: its colour (the plain card when left out); artboard: its background. */
  fill?: DesignColor;
  /** artboard and rectangle: the corner radius, in canvas units. */
  radius?: number;
  /** shape outline, connector, stroke, and the words of text and notes. */
  color?: DesignColor;
  /** connector and stroke, and a shape's outline: in canvas units. */
  strokeWidth?: number;
  /** connector: its two ends. */
  ends?: [DesignConnectorEnd, DesignConnectorEnd];
  /** connector: an arrow points at its second end (or both); a line has none. */
  arrow?: "end" | "both";
  /** stroke: points as fractions (0 to 1) of the frame's box, so moving and resizing keep them. */
  points?: [number, number][];
  /** stroke drawn with the pen: each point's curve handle, as a fraction of the box; [0, 0] is a corner. */
  handles?: [number, number][];
  /** stroke drawn with the pen: the path returns to its first point. */
  closed?: true;
  /** file and artifact: how its PDF lays out (flow when left out). */
  printMode?: DesignPrintMode;
  /** file and artifact: the PDF's paper (Letter when left out). */
  paper?: DesignPaper;
  /** file, artifact, artboard and app: a layout guide drawn over it. */
  guide?: DesignGuide;
  /** file and artifact: drawn in dark mode (`data-theme="dark"` and a dark color scheme on the page). */
  dark?: true;
  /** file: the page's own tweak values the person changed, by target (see `tweaks.ts`). */
  tweaks?: DesignTweakValues;
  /** file: saved sets of tweak values to switch between (V1, the file as it is, is never stored). */
  tweakVersions?: DesignTweakVersion[];
  /** app, styles and component: the app's folder in the workspace (`.` for the workspace folder). */
  appRoot?: string;
  /** app: the route shown, from the app's own origin (main decides the origin at mount time). */
  route?: string;
  /** component (6a, S396): the app-relative `*.canvas.{tsx,jsx}` file shown by this card. */
  componentFile?: string;
  /** component (6a, S396): the uppercase named export rendered by this card. */
  exportName?: string;
  /** app and component: the size the page or card is laid out at, in CSS pixels. */
  viewport?: { width: number; height: number };
  /** app and component: how the viewport is drawn on the canvas; `w` and `h` follow from it (4 decimals). */
  scale?: number;
  /** app and component: the page's or card's colour scheme (the Dark switch). */
  colorScheme?: "light" | "dark";
  /** app and component: a short label for a variant. */
  label?: string;
  /** app: the frame this one is a variant of (Phase 3c writes it). */
  variantOf?: string;
  /** app, component and file: the measurements the person kept with ⌥S (4c, S195), in CSS px. */
  measures?: DesignMeasure[];
  /** app, component and file (H7): approval stamp for engineering handoff. */
  readyForDev?: DesignReadyForDev;
  /** Not drawn on the canvas (it stays in the layer list). */
  hidden?: true;
  /** Cannot be moved, resized or removed until it is unlocked. */
  locked?: true;
  /** The page the frame is on. */
  pageId: string;
  createdBy: "person" | "aiden";
};

/** Kinds that print and export as a page: a workspace page or an artifact. */
export function isDesignPrintable(kind: DesignFrameKind): boolean {
  return kind === "file" || kind === "artifact";
}

/** Kinds a layout guide can be drawn over: pages, artifacts, artboards, app frames and component cards. */
export function canDesignGuide(kind: DesignFrameKind): boolean {
  return (
    kind === "file" ||
    kind === "artifact" ||
    kind === "frame" ||
    kind === "app" ||
    kind === "component"
  );
}

/** Kinds other frames can sit in, with `groupId`: a group, or an empty artboard drawn with the Frame tool. */
export function isDesignContainer(kind: DesignFrameKind): boolean {
  return kind === "group" || kind === "frame";
}

/** Kinds drawn as a line, so their box is only where the line is. */
export function isDesignLine(kind: DesignFrameKind): boolean {
  return kind === "connector" || kind === "stroke";
}

/** The smallest box a frame of this kind keeps. Drawn items can be small; pages and notes cannot. */
export function designMinSize(kind: DesignFrameKind): number {
  if (isDesignLine(kind)) return 1;
  if (kind === "text" || kind === "shape") return 8;
  // The smallest app box (a 200 px viewport at scale 0.05), so the clamp never moves a recomputed one.
  if (kind === "app") return APP_FRAME_LIMITS.minViewport * APP_FRAME_LIMITS.minScale;
  if (kind === "component")
    return COMPONENT_FRAME_LIMITS.minHeight * COMPONENT_FRAME_LIMITS.minScale;
  return DESIGN_CANVAS_LIMITS.minSize;
}

/** 5b (S235): a Styles frame's default box, and the smallest it keeps on each axis. */
export const STYLES_FRAME_BOX = { w: 960, h: 720, minW: 480, minH: 360 } as const;

/**
 * The smallest width and height a frame of this kind keeps: a Styles frame's
 * 480 × 360, a component card's 6 × 4, else `designMinSize` on both axes.
 */
export function designMinBox(kind: DesignFrameKind): { w: number; h: number } {
  if (kind === "styles") return { w: STYLES_FRAME_BOX.minW, h: STYLES_FRAME_BOX.minH };
  if (kind === "component") {
    return {
      w: COMPONENT_FRAME_LIMITS.minWidth * COMPONENT_FRAME_LIMITS.minScale,
      h: COMPONENT_FRAME_LIMITS.minHeight * COMPONENT_FRAME_LIMITS.minScale,
    };
  }
  const min = designMinSize(kind);
  return { w: min, h: min };
}

/** The Styles frame for `appRoot` on `pageId` (5b, S235: at most one per app root on a page). */
export function stylesFrameOn(
  doc: Pick<DesignCanvas, "frames">,
  pageId: string,
  appRoot: string,
): DesignFrame | undefined {
  return doc.frames.find(
    (frame) => frame.kind === "styles" && frame.pageId === pageId && frame.appRoot === appRoot,
  );
}

/**
 * The document without its Styles frames, and without the comments on them:
 * what the canvas draws and Aiden reads with design live off (5b, S235). The
 * same object when it has none, so a view of it can be memoised. Never saved.
 */
export function withoutStylesFrames<T extends Pick<DesignCanvas, "frames" | "comments">>(
  doc: T,
): T {
  if (!doc.frames.some((frame) => frame.kind === "styles")) return doc;
  const gone = new Set(
    doc.frames.filter((frame) => frame.kind === "styles").map((frame) => frame.id),
  );
  return {
    ...doc,
    frames: doc.frames.filter((frame) => !gone.has(frame.id)),
    comments: doc.comments.filter(
      (comment) => comment.frameId === undefined || !gone.has(comment.frameId),
    ),
  };
}

/** A box in a page's own CSS pixels, from the top left of its document. */
export type DesignRect = { x: number; y: number; w: number; h: number };

export type DesignCommentAnchor = {
  /** Written into the source as `data-aiden-comment`; the same as the comment's id. */
  commentId: string;
  selector: string;
  text: string;
  tag: string;
  /** The nearest `data-aiden-src` stamp: the file, or `file:line` on older pages. */
  sourcePath?: string;
  /** Where the element was when last found. */
  rect?: DesignRect;
  /** Where the pin sits, in the page's CSS pixels; it moves with the element. */
  point?: [number, number];
  /** The element's outer HTML as the page drew it, whitespace collapsed and cut to `anchorHtmlChars`. Page data. */
  html?: string;
};

export type DesignComment = {
  id: string;
  /** The page the comment is on. */
  pageId: string;
  frameId?: string;
  x: number;
  y: number;
  anchor?: DesignCommentAnchor;
  marks?: { points: [number, number][] }[];
  note: string;
  state: "open" | "sent" | "resolved";
  anchorState: "anchored" | "stale" | "lost";
  createdAt: string;
  /** An open comment waiting in the tray to go to Aiden. */
  queued?: true;
  sentAt?: string;
  resolvedAt?: string;
  /** Aiden's latest reply on the comment, cut to `replyChars`. */
  reply?: { text: string; at: string };
  /** The chat whose window left the comment. */
  chatId?: string;
};

export type DesignViewport = { x: number; y: number; zoom: number };

/**
 * A page of the canvas. Where each chat looks at it is that chat's view
 * (`view.ts`). `namedFor` is the chat a page was made for: it takes that
 * chat's title until someone renames it (`chat-pages.ts`).
 */
export type DesignPage = { id: string; name: string; namedFor?: string };

export type DesignCanvas = {
  version: 3;
  revision: number;
  /** At least one, in the order the page picker lists them. */
  pages: DesignPage[];
  /**
   * Each chat's own page, by chat id; every value is one of `pages`. Only
   * main writes it (`chat-pages.ts`); a person's save is merged in the store.
   */
  chatPages: Record<string, string>;
  frames: DesignFrame[];
  comments: DesignComment[];
  /**
   * 3b (S83): app routes (`appRouteKey(appRoot, route)`) whose last frame the
   * person took off, oldest first, so a route file Aiden writes again doesn't
   * put it back by itself. Kept by the store only.
   */
  removedAppRoutes?: string[];
  /**
   * 6a (S410): component cards (`componentCardKey(appRoot, componentFile, exportName)`)
   * whose last frame the person took off, oldest first, so writing the canvas
   * file again doesn't re-place them automatically. Kept by the store only.
   */
  removedComponentCards?: string[];
};

export const DESIGN_CANVAS_LIMITS = {
  frames: 4000,
  framesPerPage: 400,
  comments: 2000,
  pages: 200,
  pageNameChars: 60,
  chatPages: 2000,
  minSize: 40,
  maxSize: 8000,
  maxCoord: 1_000_000,
  titleChars: 120,
  noteChars: 2000,
  anchorHtmlChars: 1500,
  replyChars: 1000,
  minZoom: 0.1,
  maxZoom: 4,
  strokePoints: 2000,
  minStrokeWidth: 1,
  maxStrokeWidth: 24,
  maxRadius: 200,
  removedAppRoutes: 200,
  removedComponentCards: 200,
} as const;

export const DESIGN_WIDTHS = [390, 768, 1280, 1440] as const;

/** The design width a page frame gets when none is chosen. */
export const DESIGN_DEFAULT_FILE_WIDTH: DesignWidth = 1280;

/**
 * The box a page frame gets on the canvas at each design width: a phone at
 * full size and a whole screen, a tablet and desktops scaled to fit beside
 * other frames. 1280 keeps the long-standing 640 × 436.
 */
const DEFAULT_FILE_BOXES: Record<DesignWidth, { w: number; h: number }> = {
  390: { w: 390, h: 844 },
  768: { w: 576, h: 768 },
  1280: { w: 640, h: 436 },
  1440: { w: 720, h: 486 },
};

export function defaultFileBox(designWidth: DesignWidth = DESIGN_DEFAULT_FILE_WIDTH): {
  w: number;
  h: number;
} {
  return { ...(DEFAULT_FILE_BOXES[designWidth] ?? DEFAULT_FILE_BOXES[DESIGN_DEFAULT_FILE_WIDTH]) };
}

const FRAME_KINDS: ReadonlySet<string> = new Set<DesignFrameKind>([
  "file",
  "artifact",
  "image",
  "note",
  "group",
  "text",
  "shape",
  "connector",
  "stroke",
  "frame",
  "app",
  "styles",
  "component",
]);
const COLORS: ReadonlySet<string> = new Set(DESIGN_COLORS);
const SIDES: ReadonlySet<string> = new Set<DesignSide>(["top", "right", "bottom", "left"]);
const GUIDES: ReadonlySet<string> = new Set(DESIGN_GUIDES);
const TEXT_SIZES: ReadonlySet<string> = new Set<DesignTextSize>(["small", "medium", "large"]);
const COMMENT_STATES: ReadonlySet<string> = new Set(["open", "sent", "resolved"]);
const ANCHOR_STATES: ReadonlySet<string> = new Set(["anchored", "stale", "lost"]);
const MAX_ID_CHARS = 128;
const SAFE_CHAT_ID = /^[A-Za-z0-9._:-]{1,160}$/u;

/** A chat id safe to key a map or a file by: no slashes, and not `.` or `..`. */
export function isDesignChatId(value: unknown): value is string {
  return typeof value === "string" && SAFE_CHAT_ID.test(value) && value !== "." && value !== "..";
}
const MAX_PATH_CHARS = 1024;
const MAX_SELECTOR_CHARS = 2000;
const MAX_TAG_CHARS = 64;
const MAX_TIMESTAMP_CHARS = 64;
const MAX_MARKS = 64;
const MAX_MARK_POINTS = 2000;

export type DesignCanvasParseResult =
  | { ok: true; doc: DesignCanvas; dropped: number }
  | { ok: false; issues: string[] };

/** The id of a new canvas's first page. */
export const DESIGN_FIRST_PAGE_ID = "page-1";

export function emptyDesignCanvas(): DesignCanvas {
  return {
    version: 3,
    revision: 0,
    pages: [{ id: DESIGN_FIRST_PAGE_ID, name: "Page 1" }],
    chatPages: {},
    frames: [],
    comments: [],
  };
}

/** A workspace-relative page path as a frame stores it: trimmed, with no leading "./". */
export function designPagePath(path: string): string {
  return path.trim().replace(/^(?:\.\/)+/u, "");
}

/**
 * The frame showing a workspace page, such as design/home.html: the one on
 * `pageId` when that page shows it, else the first frame showing it on any
 * page, in document order. Undefined when no frame shows it.
 */
export function frameShowingDesignPage(
  doc: DesignCanvas,
  path: string,
  pageId?: string,
): DesignFrame | undefined {
  const wanted = designPagePath(path);
  if (!wanted) return undefined;
  const showing = doc.frames.filter((frame) => frame.kind === "file" && frame.path === wanted);
  return (
    (pageId === undefined ? undefined : showing.find((frame) => frame.pageId === pageId)) ??
    showing[0]
  );
}

/**
 * A frame named by its id or, when no frame has that id, by the workspace
 * page it shows (see `frameShowingDesignPage`), preferring the one on
 * `pageId`. Undefined when neither matches.
 */
export function designFrameByIdOrPath(
  doc: DesignCanvas,
  value: unknown,
  pageId?: string,
): DesignFrame | undefined {
  if (typeof value !== "string" || !value) return undefined;
  return (
    doc.frames.find((frame) => frame.id === value) ?? frameShowingDesignPage(doc, value, pageId)
  );
}

/** The frames on one page, in document order. */
export function framesOnPage(doc: DesignCanvas, pageId: string): DesignFrame[] {
  return doc.frames.filter((frame) => frame.pageId === pageId);
}

/**
 * Lexical check for a workspace-relative path: non-empty, at most 1 024
 * characters, no control characters or backslashes, not absolute, and no
 * empty, `.`/`..` or dot-prefixed (hidden) segment. Containment on disk is
 * the scheme's job; this only rules out what can never be valid.
 */
export function isDesignRelativePath(value: unknown): value is string {
  if (typeof value !== "string" || value.length === 0 || value.length > MAX_PATH_CHARS)
    return false;
  // eslint-disable-next-line no-control-regex -- control characters are what this refuses.
  if (/[\u0000-\u001f\u007f\\]/.test(value)) return false;
  if (value.startsWith("/") || /^[A-Za-z]:/.test(value)) return false;
  return value.split("/").every((segment) => segment.length > 0 && !segment.startsWith("."));
}

export function parseDesignCanvas(value: unknown): DesignCanvasParseResult {
  if (!isRecord(value)) return { ok: false, issues: ["The canvas document is not an object."] };
  const issues: string[] = [];
  if (value.version !== 3) issues.push("The canvas document is not version 3.");
  const revision = value.revision;
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) {
    issues.push("The canvas revision is not a non-negative integer.");
  }
  if (!Array.isArray(value.frames)) issues.push("The canvas frames are not a list.");
  if (!Array.isArray(value.comments)) issues.push("The canvas comments are not a list.");
  if (issues.length > 0) return { ok: false, issues };

  const { pages, dropped: droppedPages } = parsePages(value.pages);
  let dropped = droppedPages;
  const pageIds = new Set(pages.map((page) => page.id));
  const firstPageId = pages[0]!.id;
  const pageOf = (raw: unknown) => {
    const id = isRecord(raw) ? identifier(raw.pageId) : undefined;
    return id && pageIds.has(id) ? id : firstPageId;
  };
  const chatPages: Record<string, string> = {};
  if (isRecord(value.chatPages)) {
    let kept = 0;
    for (const [chatId, pageId] of Object.entries(value.chatPages)) {
      if (!isDesignChatId(chatId) || typeof pageId !== "string" || !pageIds.has(pageId)) continue;
      // Past the cap an entry is dropped and counted, as frames are, so the canvas is never set aside.
      if (kept >= DESIGN_CANVAS_LIMITS.chatPages) {
        dropped += 1;
        continue;
      }
      chatPages[chatId] = pageId;
      kept += 1;
    }
  }

  const frames: DesignFrame[] = [];
  const frameIds = new Set<string>();
  const perPage = new Map<string, number>();
  // 5b (S235): one Styles frame per app root on a page; the first in document order is kept.
  const stylesKeys = new Set<string>();
  const measuresPerPage = new Map<string, number>();
  for (const raw of value.frames as unknown[]) {
    const pageId = pageOf(raw);
    const room =
      frames.length < DESIGN_CANVAS_LIMITS.frames &&
      (perPage.get(pageId) ?? 0) < DESIGN_CANVAS_LIMITS.framesPerPage;
    const frame = room ? parseFrame(raw, pageId) : null;
    const stylesKey =
      frame?.kind === "styles" ? `${frame.pageId}\u0000${frame.appRoot}` : undefined;
    if (
      !frame ||
      frameIds.has(frame.id) ||
      (stylesKey !== undefined && stylesKeys.has(stylesKey))
    ) {
      dropped += 1;
      continue;
    }
    if (stylesKey !== undefined) stylesKeys.add(stylesKey);
    frameIds.add(frame.id);
    perPage.set(pageId, (perPage.get(pageId) ?? 0) + 1);
    // 4c (S195): a frame keeps its first 20 measurements and a page its first 100, frame by frame.
    if (isRecord(raw) && raw.measures !== undefined) {
      const used = measuresPerPage.get(pageId) ?? 0;
      const room = canKeepMeasures(frame.kind) ? DESIGN_MEASURE_LIMITS.perPage - used : 0;
      const { measures, dropped: droppedMeasures } = parseDesignMeasureList(raw.measures, room);
      dropped += droppedMeasures;
      if (measures.length > 0) {
        frame.measures = measures;
        measuresPerPage.set(pageId, used + measures.length);
      }
    }
    frames.push(frame);
  }
  // A frame belongs to a group or artboard on its own page only, and those do not nest.
  const groupPages = new Map(
    frames
      .filter((frame) => isDesignContainer(frame.kind))
      .map((frame) => [frame.id, frame.pageId]),
  );
  for (const frame of frames) {
    if (
      frame.groupId !== undefined &&
      (isDesignContainer(frame.kind) || groupPages.get(frame.groupId) !== frame.pageId)
    ) {
      delete frame.groupId;
    }
  }
  const framePages = new Map(frames.map((frame) => [frame.id, frame.pageId]));

  const comments: DesignComment[] = [];
  const commentIds = new Set<string>();
  for (const raw of value.comments as unknown[]) {
    const comment =
      comments.length < DESIGN_CANVAS_LIMITS.comments ? parseComment(raw, pageOf(raw)) : null;
    if (!comment || commentIds.has(comment.id)) {
      dropped += 1;
      continue;
    }
    if (comment.frameId !== undefined && !frameIds.has(comment.frameId)) delete comment.frameId;
    // A comment on a frame is on that frame's page.
    if (comment.frameId !== undefined) comment.pageId = framePages.get(comment.frameId)!;
    commentIds.add(comment.id);
    comments.push(comment);
  }

  const removedAppRoutes = Array.isArray(value.removedAppRoutes)
    ? [...new Set((value.removedAppRoutes as unknown[]).filter(isAppRouteKey))].slice(
        -DESIGN_CANVAS_LIMITS.removedAppRoutes,
      )
    : [];
  const removedComponentCards = Array.isArray(value.removedComponentCards)
    ? [...new Set((value.removedComponentCards as unknown[]).filter(isComponentCardKey))].slice(
        -DESIGN_CANVAS_LIMITS.removedComponentCards,
      )
    : [];

  return {
    ok: true,
    // Arrows and lines follow the frames they are on, so a document read back is already up to date.
    doc: syncConnectors({
      version: 3,
      revision: revision as number,
      pages,
      chatPages,
      frames,
      comments,
      ...(removedAppRoutes.length > 0 ? { removedAppRoutes } : {}),
      ...(removedComponentCards.length > 0 ? { removedComponentCards } : {}),
    }),
    dropped,
  };
}

const APP_ROUTE_KEY_CHARS = 2300;

/** 3b (S83): one app route as `removedAppRoutes` and the save's `undoneRoutes` name it. */
export function appRouteKey(appRoot: string, route: string): string {
  return `${appRoot}\u0000${route}`;
}

/** An app root and a route joined by NUL, each valid, at most 2 300 characters. */
export function isAppRouteKey(value: unknown): value is string {
  if (typeof value !== "string" || value.length > APP_ROUTE_KEY_CHARS) return false;
  const split = value.indexOf("\u0000");
  if (split < 0 || value.indexOf("\u0000", split + 1) >= 0) return false;
  return (
    isAppRoot(value.slice(0, split)) &&
    appRouteFrom(value.slice(split + 1)) === value.slice(split + 1)
  );
}

/** The app routes the frames of `doc` show. */
export function shownAppRoutes(doc: Pick<DesignCanvas, "frames">): Set<string> {
  return new Set(
    doc.frames.flatMap((frame) =>
      frame.kind === "app" && frame.appRoot !== undefined && frame.route !== undefined
        ? [appRouteKey(frame.appRoot, frame.route)]
        : [],
    ),
  );
}

/**
 * The removed app routes `after` should carry when it replaces `before`. The
 * list is the store's alone, so whatever `after` says is ignored: with
 * `byPerson`, a route every frame of which is gone joins; any route a frame of
 * `after` shows leaves; a route in `undone` (the person's undo of an Aiden
 * placement) isn't noted.
 */
export function withRemovedAppRoutes<T extends DesignCanvas>(
  before: DesignCanvas,
  after: T,
  byPerson: boolean,
  undone: ReadonlySet<string> = new Set(),
): T {
  const shown = shownAppRoutes(after);
  const gone = byPerson
    ? [...shownAppRoutes(before)].filter((entry) => !shown.has(entry) && !undone.has(entry))
    : [];
  const kept = (before.removedAppRoutes ?? []).filter(
    (entry) => !shown.has(entry) && !gone.includes(entry),
  );
  const removedAppRoutes = [...kept, ...gone].slice(-DESIGN_CANVAS_LIMITS.removedAppRoutes);
  const { removedAppRoutes: _ignored, ...rest } = after;
  return (removedAppRoutes.length > 0 ? { ...rest, removedAppRoutes } : rest) as T;
}

/** 6a (S410): the component cards the frames of `doc` show. */
export function shownComponentCards(doc: Pick<DesignCanvas, "frames">): Set<string> {
  return new Set(
    doc.frames.flatMap((frame) =>
      frame.kind === "component" &&
      frame.appRoot !== undefined &&
      frame.componentFile !== undefined &&
      frame.exportName !== undefined
        ? [componentCardKey(frame.appRoot, frame.componentFile, frame.exportName)]
        : [],
    ),
  );
}

/**
 * 6a (S410): the removed component cards `after` should carry when it replaces
 * `before`. Mirrors `withRemovedAppRoutes` verbatim.
 */
export function withRemovedComponentCards<T extends DesignCanvas>(
  before: DesignCanvas,
  after: T,
  byPerson: boolean,
  undone: ReadonlySet<string> = new Set(),
): T {
  const shown = shownComponentCards(after);
  const gone = byPerson
    ? [...shownComponentCards(before)].filter((entry) => !shown.has(entry) && !undone.has(entry))
    : [];
  const kept = (before.removedComponentCards ?? []).filter(
    (entry) => !shown.has(entry) && !gone.includes(entry),
  );
  const removedComponentCards = [...kept, ...gone].slice(
    -DESIGN_CANVAS_LIMITS.removedComponentCards,
  );
  const { removedComponentCards: _ignored, ...rest } = after;
  return (removedComponentCards.length > 0 ? { ...rest, removedComponentCards } : rest) as T;
}

/** The pages of a document; never empty, and ids are unique. `dropped` counts pages past the limit. */
function parsePages(value: unknown): { pages: DesignPage[]; dropped: number } {
  const pages: DesignPage[] = [];
  const ids = new Set<string>();
  let dropped = 0;
  if (Array.isArray(value)) {
    for (const raw of value) {
      if (!isRecord(raw)) continue;
      const id = identifier(raw.id);
      if (!id || ids.has(id)) continue;
      ids.add(id);
      if (pages.length >= DESIGN_CANVAS_LIMITS.pages) {
        dropped += 1;
        continue;
      }
      const page: DesignPage = { id, name: pageName(raw.name, pages.length) };
      if (isDesignChatId(raw.namedFor)) page.namedFor = raw.namedFor;
      pages.push(page);
    }
  }
  if (pages.length === 0) pages.push({ id: DESIGN_FIRST_PAGE_ID, name: "Page 1" });
  return { pages, dropped };
}

function pageName(value: unknown, index: number): string {
  const name =
    typeof value === "string" ? value.trim().slice(0, DESIGN_CANVAS_LIMITS.pageNameChars) : "";
  return name || `Page ${index + 1}`;
}

function parseFrame(value: unknown, pageId: string): DesignFrame | null {
  if (!isRecord(value)) return null;
  const id = identifier(value.id);
  const kind = value.kind;
  if (!id || typeof kind !== "string" || !FRAME_KINDS.has(kind)) return null;
  const x = finite(value.x);
  const y = finite(value.y);
  const w = finite(value.w);
  const h = finite(value.h);
  if (x === undefined || y === undefined || w === undefined || h === undefined) return null;
  const frame: DesignFrame = {
    id,
    kind: kind as DesignFrameKind,
    title:
      typeof value.title === "string" ? value.title.slice(0, DESIGN_CANVAS_LIMITS.titleChars) : "",
    x: clampCoord(x),
    y: clampCoord(y),
    w: clampSize(w, kind as DesignFrameKind, "w"),
    h: clampSize(h, kind as DesignFrameKind, "h"),
    pageId,
    createdBy: value.createdBy === "aiden" ? "aiden" : "person",
  };
  const groupId = identifier(value.groupId);
  if (groupId) frame.groupId = groupId;
  if (
    frame.kind !== "app" &&
    frame.kind !== "component" &&
    (DESIGN_WIDTHS as readonly unknown[]).includes(value.designWidth)
  ) {
    frame.designWidth = value.designWidth as DesignWidth;
  }
  if (frame.kind === "file" || frame.kind === "image") {
    if (!isDesignRelativePath(value.path)) return null;
    frame.path = value.path;
  }
  if (frame.kind === "app" && !parseAppFields(frame, value)) return null;
  if (frame.kind === "component" && !parseComponentFields(frame, value)) return null;
  if (frame.kind === "styles") {
    if (!isAppRoot(value.appRoot)) return null;
    frame.appRoot = value.appRoot;
  }
  if (frame.kind === "artifact") {
    const mediaId = identifier(value.mediaId);
    if (!mediaId) return null;
    frame.mediaId = mediaId;
    if (isDesignChatId(value.chatId)) frame.chatId = value.chatId;
  }
  if (frame.kind === "note" || frame.kind === "text") {
    frame.text =
      typeof value.text === "string" ? value.text.slice(0, DESIGN_CANVAS_LIMITS.noteChars) : "";
  }
  if (
    (frame.kind === "text" || frame.kind === "note") &&
    typeof value.size === "string" &&
    TEXT_SIZES.has(value.size)
  ) {
    frame.size = value.size as DesignTextSize;
  }
  if (frame.kind === "shape") {
    if (value.shape !== "rect" && value.shape !== "oval") return null;
    frame.shape = value.shape;
    if (typeof value.text === "string" && value.text)
      frame.text = value.text.slice(0, DESIGN_CANVAS_LIMITS.noteChars);
    if (isColor(value.fill)) frame.fill = value.fill;
  }
  if ((frame.kind === "note" || frame.kind === "frame") && isColor(value.fill))
    frame.fill = value.fill;
  if (frame.kind === "frame" || (frame.kind === "shape" && frame.shape === "rect")) {
    const radius = finite(value.radius);
    if (radius !== undefined)
      frame.radius = clamp(Math.round(radius), 0, DESIGN_CANVAS_LIMITS.maxRadius);
  }
  if (canDesignGuide(frame.kind) && typeof value.guide === "string" && GUIDES.has(value.guide)) {
    frame.guide = value.guide as DesignGuide;
  }
  if (value.hidden === true) frame.hidden = true;
  if (value.locked === true) frame.locked = true;
  if (canMarkReadyForDev(frame.kind) && value.readyForDev !== undefined) {
    const readyForDev = parseReadyForDev(value.readyForDev);
    if (readyForDev) frame.readyForDev = readyForDev;
  }
  if (isDesignPrintable(frame.kind) && value.dark === true) frame.dark = true;
  if (frame.kind === "file") {
    const tweaks = parseDesignTweakValues(value.tweaks);
    if (tweaks) frame.tweaks = tweaks;
    const versions = parseDesignTweakVersions(value.tweakVersions);
    if (versions) frame.tweakVersions = versions;
  }
  if (
    frame.kind === "shape" ||
    frame.kind === "text" ||
    frame.kind === "note" ||
    isDesignLine(frame.kind)
  ) {
    if (isColor(value.color)) frame.color = value.color;
  }
  if (frame.kind === "shape" || isDesignLine(frame.kind)) {
    const width = finite(value.strokeWidth);
    if (width !== undefined) {
      frame.strokeWidth = clamp(
        width,
        DESIGN_CANVAS_LIMITS.minStrokeWidth,
        DESIGN_CANVAS_LIMITS.maxStrokeWidth,
      );
    }
  }
  if (frame.kind === "connector") {
    if (!Array.isArray(value.ends) || value.ends.length !== 2) return null;
    const from = parseEnd(value.ends[0]);
    const to = parseEnd(value.ends[1]);
    if (!from || !to) return null;
    frame.ends = [from, to];
    if (value.arrow === "end" || value.arrow === "both") frame.arrow = value.arrow;
  }
  if (isDesignPrintable(frame.kind)) {
    if (value.printMode === "flow" || value.printMode === "fixed")
      frame.printMode = value.printMode;
    if (value.paper === "letter" || value.paper === "a4") frame.paper = value.paper;
  }
  if (frame.kind === "stroke") {
    const points = parseFractions(value.points);
    if (!points || points.length < 2) return null;
    frame.points = points;
    const handles = parseFractions(value.handles, 1);
    if (handles && handles.length === points.length) frame.handles = handles;
    if (value.closed === true && frame.handles) frame.closed = true;
  }
  return frame;
}

/** An app frame's fields (D15). The box is recomputed from the viewport and scale, so it can't disagree. */
function parseAppFields(frame: DesignFrame, value: Record<string, unknown>): boolean {
  if (!isAppRoot(value.appRoot)) return false;
  const route = appRouteFrom(value.route);
  if (route === null) return false;
  const viewport = value.viewport;
  if (
    !isRecord(viewport) ||
    !isAppViewportSide(viewport.width) ||
    !isAppViewportSide(viewport.height)
  )
    return false;
  if (!isAppScale(value.scale)) return false;
  frame.appRoot = value.appRoot;
  frame.route = route;
  frame.viewport = { width: viewport.width, height: viewport.height };
  frame.scale = fitAppScale(frame.viewport, value.scale, DESIGN_CANVAS_LIMITS.maxSize);
  const box = appFrameBox(frame.viewport, frame.scale);
  frame.w = box.w;
  frame.h = box.h;
  if (value.colorScheme === "light" || value.colorScheme === "dark")
    frame.colorScheme = value.colorScheme;
  if (typeof value.label === "string" && value.label.trim())
    frame.label = value.label.slice(0, APP_FRAME_LIMITS.labelChars);
  const variantOf = identifier(value.variantOf);
  if (variantOf) frame.variantOf = variantOf;
  return true;
}

/** A component card frame's fields (6a, S396). Recomputes box from viewport and scale. */
function parseComponentFields(frame: DesignFrame, value: Record<string, unknown>): boolean {
  if (!isAppRoot(value.appRoot)) return false;
  if (!isComponentCanvasFile(value.componentFile)) return false;
  if (!isComponentExportName(value.exportName)) return false;
  const viewport = value.viewport;
  if (
    !isRecord(viewport) ||
    !isComponentViewportWidth(viewport.width) ||
    !isComponentViewportHeight(viewport.height)
  )
    return false;
  if (!isAppScale(value.scale)) return false;
  frame.appRoot = value.appRoot;
  frame.componentFile = value.componentFile;
  frame.exportName = value.exportName;
  frame.viewport = { width: viewport.width, height: viewport.height };
  frame.scale = fitAppScale(frame.viewport, value.scale, DESIGN_CANVAS_LIMITS.maxSize);
  const box = appFrameBox(frame.viewport, frame.scale);
  frame.w = box.w;
  frame.h = box.h;
  if (value.colorScheme === "light" || value.colorScheme === "dark")
    frame.colorScheme = value.colorScheme;
  if (typeof value.label === "string" && value.label.trim())
    frame.label = value.label.slice(0, APP_FRAME_LIMITS.labelChars);
  return true;
}

function isColor(value: unknown): value is DesignColor {
  return typeof value === "string" && COLORS.has(value);
}

function parseEnd(value: unknown): DesignConnectorEnd | null {
  if (!isRecord(value)) return null;
  const x = finite(value.x);
  const y = finite(value.y);
  if (x === undefined || y === undefined) return null;
  const end: DesignConnectorEnd = { x: clampCoord(x), y: clampCoord(y) };
  const frameId = identifier(value.frameId);
  if (frameId) {
    end.frameId = frameId;
    if (typeof value.side === "string" && SIDES.has(value.side))
      end.side = value.side as DesignSide;
  }
  return end;
}

/** Points as fractions of a box: at most `strokePoints` of them, each within `-reach..1 + reach`. */
function parseFractions(value: unknown, reach = 0): [number, number][] | undefined {
  if (!Array.isArray(value)) return undefined;
  const points: [number, number][] = [];
  for (const point of value.slice(0, DESIGN_CANVAS_LIMITS.strokePoints)) {
    if (!Array.isArray(point) || point.length !== 2) return undefined;
    const px = finite(point[0]);
    const py = finite(point[1]);
    if (px === undefined || py === undefined) return undefined;
    points.push([clamp(px, -reach, 1 + reach), clamp(py, -reach, 1 + reach)]);
  }
  return points;
}

function parseComment(value: unknown, pageId: string): DesignComment | null {
  if (!isRecord(value)) return null;
  const id = identifier(value.id);
  const x = finite(value.x);
  const y = finite(value.y);
  if (!id || x === undefined || y === undefined) return null;
  if (typeof value.note !== "string") return null;
  if (typeof value.state !== "string" || !COMMENT_STATES.has(value.state)) return null;
  if (typeof value.anchorState !== "string" || !ANCHOR_STATES.has(value.anchorState)) return null;
  if (typeof value.createdAt !== "string" || value.createdAt.length > MAX_TIMESTAMP_CHARS)
    return null;
  const comment: DesignComment = {
    id,
    pageId,
    x: clampCoord(x),
    y: clampCoord(y),
    note: value.note.slice(0, DESIGN_CANVAS_LIMITS.noteChars),
    state: value.state as DesignComment["state"],
    anchorState: value.anchorState as DesignComment["anchorState"],
    createdAt: value.createdAt,
  };
  const frameId = identifier(value.frameId);
  if (frameId) comment.frameId = frameId;
  const anchor = parseAnchor(value.anchor);
  if (anchor) comment.anchor = anchor;
  const marks = parseMarks(value.marks);
  if (marks) comment.marks = marks;
  if (value.queued === true && comment.state === "open") comment.queued = true;
  const sentAt = timestamp(value.sentAt);
  if (sentAt && comment.state !== "open") comment.sentAt = sentAt;
  const resolvedAt = timestamp(value.resolvedAt);
  if (resolvedAt && comment.state === "resolved") comment.resolvedAt = resolvedAt;
  if (isRecord(value.reply) && typeof value.reply.text === "string" && value.reply.text.trim()) {
    const at = timestamp(value.reply.at);
    if (at)
      comment.reply = { text: value.reply.text.slice(0, DESIGN_CANVAS_LIMITS.replyChars), at };
  }
  if (isDesignChatId(value.chatId)) comment.chatId = value.chatId;
  return comment;
}

function parseAnchor(value: unknown): DesignCommentAnchor | undefined {
  if (!isRecord(value)) return undefined;
  const commentId = identifier(value.commentId);
  const { selector, text, tag } = value;
  if (
    !commentId ||
    typeof selector !== "string" ||
    typeof text !== "string" ||
    typeof tag !== "string"
  ) {
    return undefined;
  }
  const anchor: DesignCommentAnchor = {
    commentId,
    selector: selector.slice(0, MAX_SELECTOR_CHARS),
    text: text.slice(0, DESIGN_CANVAS_LIMITS.noteChars),
    tag: tag.slice(0, MAX_TAG_CHARS),
  };
  if (typeof value.sourcePath === "string" && isSourceStamp(value.sourcePath))
    anchor.sourcePath = value.sourcePath;
  const rect = parseRect(value.rect);
  if (rect) anchor.rect = rect;
  if (Array.isArray(value.point) && value.point.length === 2) {
    const px = finite(value.point[0]);
    const py = finite(value.point[1]);
    if (px !== undefined && py !== undefined) anchor.point = [clampCoord(px), clampCoord(py)];
  }
  if (typeof value.html === "string" && value.html)
    anchor.html = clippedUnicode(value.html, DESIGN_CANVAS_LIMITS.anchorHtmlChars, "");
  return anchor;
}

function parseRect(value: unknown): DesignRect | undefined {
  if (!isRecord(value)) return undefined;
  const x = finite(value.x);
  const y = finite(value.y);
  const w = finite(value.w);
  const h = finite(value.h);
  if (x === undefined || y === undefined || w === undefined || h === undefined) return undefined;
  return {
    x: clampCoord(x),
    y: clampCoord(y),
    w: Math.max(0, clampCoord(w)),
    h: Math.max(0, clampCoord(h)),
  };
}

function timestamp(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 && value.length <= MAX_TIMESTAMP_CHARS
    ? value
    : undefined;
}

/**
 * A source stamp: a workspace-relative path with an optional `:line`. A colon
 * anywhere in the path part refuses (Phase 4a, S142), so a raw `ws:` stamp or
 * any `scheme:` form never survives a parse.
 */
export function isSourceStamp(value: string): boolean {
  const match = /^(.*?)(?::(\d{1,7}))?$/u.exec(value);
  return Boolean(match && !match[1]!.includes(":") && isDesignRelativePath(match[1]));
}

function parseMarks(value: unknown): DesignComment["marks"] {
  if (!Array.isArray(value)) return undefined;
  const marks: { points: [number, number][] }[] = [];
  for (const mark of value.slice(0, MAX_MARKS)) {
    if (!isRecord(mark) || !Array.isArray(mark.points)) continue;
    const points: [number, number][] = [];
    for (const point of mark.points.slice(0, MAX_MARK_POINTS)) {
      if (!Array.isArray(point) || point.length !== 2) continue;
      const px = finite(point[0]);
      const py = finite(point[1]);
      if (px !== undefined && py !== undefined) points.push([clampCoord(px), clampCoord(py)]);
    }
    if (points.length > 0) marks.push({ points });
  }
  return marks.length > 0 ? marks : undefined;
}

function identifier(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 && value.length <= MAX_ID_CHARS
    ? value
    : undefined;
}

function finite(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function clampCoord(value: number): number {
  return clamp(value, -DESIGN_CANVAS_LIMITS.maxCoord, DESIGN_CANVAS_LIMITS.maxCoord);
}

function clampSize(value: number, kind: DesignFrameKind, axis: "w" | "h"): number {
  return clamp(value, designMinBox(kind)[axis], DESIGN_CANVAS_LIMITS.maxSize);
}
