// Find a frame (⌘F, S192): every page's frames as rows the find field ranks.
// Pure, so the popover and its tests share one list.

import { rankMatches, type MatchRange } from "../lib/text-match";
import { readingOrder } from "../shared/design-canvas/arrange";
import { isDesignLine, type DesignCanvas, type DesignFrame } from "../shared/design-canvas/schema";
import { designItemName, designKindName } from "./item-names";

/** The most rows the find field shows. */
export const FRAME_SEARCH_LIMIT = 50;
/** How much of a note's, text's or shape's words it matches by. */
const WORDS_CHARS = 200;

export type FrameSearchItem = {
  frameId: string;
  pageId: string;
  pageName: string;
  title: string;
  /** The row's second line: the page when it isn't on screen, then the route, the file or the kind. */
  detail: string;
  keywords: string[];
};

const basename = (path: string) => path.slice(path.lastIndexOf("/") + 1) || path;

function describe(frame: DesignFrame): string {
  if (frame.kind === "app" && frame.route) return frame.route;
  if (frame.kind === "component" && frame.componentFile) return basename(frame.componentFile);
  if (frame.path) return basename(frame.path);
  return designKindName(frame);
}

function keywordsOf(frame: DesignFrame): string[] {
  const words: string[] = [];
  if (frame.label) words.push(frame.label);
  if (frame.route) words.push(frame.route);
  if (frame.componentFile) words.push(frame.componentFile, basename(frame.componentFile));
  if (frame.exportName) words.push(frame.exportName);
  if (frame.path) words.push(frame.path, basename(frame.path));
  if ((frame.kind === "note" || frame.kind === "text" || frame.kind === "shape") && frame.text) {
    words.push(frame.text.slice(0, WORDS_CHARS));
  }
  return words;
}

/**
 * Every frame on every page but lines (connectors, strokes) and hidden ones:
 * the page on screen first, then the others in page order, each page in
 * reading order.
 */
export function frameSearchItems(doc: DesignCanvas, pageId: string): FrameSearchItem[] {
  const pages = [
    ...doc.pages.filter((page) => page.id === pageId),
    ...doc.pages.filter((page) => page.id !== pageId),
  ];
  return pages.flatMap((page) => {
    const frames = doc.frames.filter(
      (frame) => frame.pageId === page.id && !frame.hidden && !isDesignLine(frame.kind),
    );
    return readingOrder(frames, "row").map((frame) => ({
      frameId: frame.id,
      pageId: page.id,
      pageName: page.name,
      title: designItemName(frame),
      detail: page.id === pageId ? describe(frame) : `${page.name} · ${describe(frame)}`,
      keywords: keywordsOf(frame),
    }));
  });
}

/** The best matches, at most 50; an empty query lists the first 50 in order. */
export function searchFrames(
  items: readonly FrameSearchItem[],
  query: string,
): Array<{ item: FrameSearchItem; ranges: MatchRange[] }> {
  return rankMatches(items, query, (item) => ({
    title: item.title,
    keywords: item.keywords,
  })).slice(0, FRAME_SEARCH_LIMIT);
}
