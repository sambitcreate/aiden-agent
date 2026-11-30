// Directions of a live app page (design mode v2 Phase 5c, S245 and S335):
// which frames are directions of an original, the set's directions, and the
// canvas change Adopt makes. Pure, and shared by main's Adopt handler and the
// renderer's menus, so both agree on what a direction is. Everything here is
// decided by the stored document's frames and routes, never by the page.

import { variantRootOf } from "./app-variants.js";
import { commentsWithoutFrames } from "./comments.js";
import { syncConnectors } from "./connectors.js";
import { fitGroupToMembers, refitGroups } from "./placement.js";
import type { DesignCanvas, DesignFrame } from "./schema.js";

/** A frame's route split into the page's path (no trailing `/`, except `/` itself) and its query and hash, kept for the copy. */
export function pagePath(route: string): { path: string; query: string } {
  const cut = route.search(/[?#]/u);
  let page = cut < 0 ? route : route.slice(0, cut);
  while (page.length > 1 && page.endsWith("/")) page = page.slice(0, -1);
  return { path: page, query: cut < 0 ? "" : route.slice(cut) };
}

const VARIANT_SUFFIX = /-v[2-9]$/u;

/** A name without its trailing `-v2`…`-v9`; unchanged when stripping would leave nothing. */
export function stripVariant(name: string): string {
  const stripped = name.replace(VARIANT_SUFFIX, "");
  return stripped.length > 0 ? stripped : name;
}

/** The path a page's variants are named from: the last segment without `-v2`…`-v9`, and `/` as `/index`. */
export function variantBase(page: string): string {
  if (page === "/") return "/index";
  const slash = page.lastIndexOf("/");
  return page.slice(0, slash + 1) + stripVariant(page.slice(slash + 1));
}

/** Whether a page path is an original's, not a copy's (S245): `/`, or a path `variantBase` leaves as it is. */
export function isOriginalPath(page: string): boolean {
  return page === "/" || variantBase(page) === page;
}

/** Direction `n`'s page path for an original's page path: `/pricing` → `/pricing-v2`, `/` → `/index-v2`. */
export function directionPathOf(originalPath: string, n: number): string {
  return `${variantBase(originalPath)}-v${n}`;
}

/** The `n` of `page` as a direction of `originalPath` (2…9), or null. */
function directionNumber(originalPath: string, page: string): number | null {
  if (!isOriginalPath(originalPath)) return null;
  const prefix = `${variantBase(originalPath)}-v`;
  if (!page.startsWith(prefix)) return null;
  const digit = page.slice(prefix.length);
  return /^[2-9]$/u.test(digit) ? Number(digit) : null;
}

const rootOf = (frame: DesignFrame) => frame.appRoot ?? ".";
const pathOf = (frame: DesignFrame) => (frame.route === undefined ? undefined : pagePath(frame.route).path);
const isAppWithRoute = (frame: DesignFrame | undefined): frame is DesignFrame & { route: string } =>
  frame?.kind === "app" && frame.route !== undefined;

export type DirectionOf = { original: DesignFrame; direction: DesignFrame; n: number; base: string };

/**
 * Whether `frameId` is a direction (S245): an app frame whose `variantOf`
 * names an app frame of the same app root on its page, whose page path is an
 * original's, and whose own page path is that original's base plus `-v2`…`-v9`.
 * `n` comes from the page path, never from the frame's label.
 */
export function directionOf(doc: DesignCanvas, frameId: string): DirectionOf | null {
  const direction = doc.frames.find((entry) => entry.id === frameId);
  if (!isAppWithRoute(direction) || direction.variantOf === undefined) return null;
  const original = variantRootOf(doc, direction);
  if (original === direction || !isAppWithRoute(original) || rootOf(original) !== rootOf(direction)) return null;
  const originalPath = pathOf(original)!;
  const n = directionNumber(originalPath, pathOf(direction)!);
  return n === null ? null : { original, direction, n, base: variantBase(originalPath) };
}

/**
 * The set's directions (S245): the distinct direction page paths among the
 * frames of `original`'s set on its page, sorted by `n` (so at most eight);
 * every app frame of those paths and the original's app root on any page
 * (`frameIds`, what Adopt takes off); and the original's views, the set's
 * other frames of the original's own page path, which stay.
 */
export function setDirections(doc: DesignCanvas, original: DesignFrame): { paths: string[]; frameIds: string[]; views: string[] } {
  if (!isAppWithRoute(original)) return { paths: [], frameIds: [], views: [] };
  const appRoot = rootOf(original);
  const originalPath = pathOf(original)!;
  const members = doc.frames.filter(
    (entry) => entry.pageId === original.pageId && entry.variantOf === original.id && entry.id !== original.id && isAppWithRoute(entry) && rootOf(entry) === appRoot,
  );
  const numbers = new Map<string, number>();
  const views: string[] = [];
  for (const member of members) {
    const page = pathOf(member)!;
    if (page === originalPath) {
      views.push(member.id);
      continue;
    }
    const n = directionNumber(originalPath, page);
    if (n !== null) numbers.set(page, n);
  }
  const paths = [...numbers.keys()].sort((a, b) => numbers.get(a)! - numbers.get(b)!);
  const wanted = new Set(paths);
  const frameIds = doc.frames
    .filter((entry) => isAppWithRoute(entry) && rootOf(entry) === appRoot && entry.id !== original.id && wanted.has(pathOf(entry)!))
    .map((entry) => entry.id);
  return { paths, frameIds, views };
}

type AdoptCanvasInput = { originalId: string; appRoot: string; directionPaths: readonly string[] };

/** The app frames Adopt takes off: every frame of `appRoot` showing one of `directionPaths`, on any page. */
function directionFrames(doc: DesignCanvas, input: AdoptCanvasInput): DesignFrame[] {
  const paths = new Set(input.directionPaths);
  return doc.frames.filter(
    (entry) => entry.id !== input.originalId && isAppWithRoute(entry) && rootOf(entry) === input.appRoot && paths.has(pathOf(entry)!),
  );
}

/** The unlocked or locked `kind: "group"` frames that hold any of `frames`; artboards are never changed (S335). */
function groupsHolding(doc: DesignCanvas, frames: readonly DesignFrame[]): DesignFrame[] {
  const ids = new Set(frames.map((entry) => entry.groupId).filter((id): id is string => id !== undefined));
  return doc.frames.filter((entry) => ids.has(entry.id) && entry.kind === "group");
}

/**
 * What Adopt would change that is locked (S249's 4): a locked direction frame
 * on any page, a locked original, and a locked group that would be refitted
 * or dissolved. The mutator refuses `locked` when this isn't empty.
 */
export function adoptLockedFrames(doc: DesignCanvas, input: AdoptCanvasInput): string[] {
  const removed = directionFrames(doc, input);
  const original = doc.frames.find((entry) => entry.id === input.originalId);
  const locked = [
    ...(original?.locked ? [original.id] : []),
    ...removed.filter((entry) => entry.locked).map((entry) => entry.id),
    ...groupsHolding(doc, removed)
      .filter((entry) => entry.locked)
      .map((entry) => entry.id),
  ];
  return [...new Set(locked)];
}

/**
 * Adopt's canvas change (S335): takes off every direction frame, with their
 * comments, and re-syncs connectors. A `kind: "group"` that lost a member and
 * holds one or none is dissolved (a lone survivor keeps its place with no
 * group, and the group's comments and connector ends go too); the set's own
 * group is fitted to what is left, and any other group is refitted, keeping a
 * person's size. Locked groups and artboards are left as they are; the
 * mutator refuses locks before this runs. `removed` lists the app frames
 * taken off and `groups` the dissolved groups.
 */
export function adoptCanvasChange(
  doc: DesignCanvas,
  input: AdoptCanvasInput,
): { doc: DesignCanvas; removed: string[]; groups: string[] } {
  const leaving = directionFrames(doc, input);
  if (leaving.length === 0) return { doc, removed: [], groups: [] };
  const removed = leaving.map((entry) => entry.id);
  const gone = new Set(removed);
  const original = doc.frames.find((entry) => entry.id === input.originalId);
  const touched = groupsHolding(doc, leaving).filter((entry) => !entry.locked);
  const dissolved: string[] = [];
  const fitted: string[] = [];
  for (const group of touched) {
    const left = doc.frames.filter((entry) => entry.groupId === group.id && entry.pageId === group.pageId && !gone.has(entry.id));
    if (left.length <= 1) dissolved.push(group.id);
    else fitted.push(group.id);
  }
  const deleted = new Set([...gone, ...dissolved]);
  const ungrouped = new Set(dissolved);
  const frames = doc.frames
    .filter((entry) => !deleted.has(entry.id))
    .map((entry) => {
      if (entry.groupId === undefined || !ungrouped.has(entry.groupId)) return entry;
      const { groupId: _groupId, ...rest } = entry;
      return rest;
    });
  let next = syncConnectors({ ...doc, frames, comments: commentsWithoutFrames(doc.comments, deleted) });
  const setGroup = original?.groupId !== undefined && fitted.includes(original.groupId) ? original.groupId : undefined;
  if (setGroup !== undefined) next = fitGroupToMembers(next, setGroup);
  next = refitGroups(
    next,
    fitted.filter((id) => id !== setGroup),
  );
  return { doc: next, removed, groups: dissolved };
}
