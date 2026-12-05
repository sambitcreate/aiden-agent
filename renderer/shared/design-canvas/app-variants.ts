// Variant sets of live app frames (design mode v2 Phases 3b and 3c, S85 and
// S93): a variant goes right of its set, top-aligned with the original, in the
// original's group or in a new group made around both. Shared by Aiden's
// canvas_place_frame and the person's Add view at width and Duplicate page as
// variant, so both place a variant the same way.

import { appFrameBox } from "./app-frame.js";
import { syncConnectors } from "./connectors.js";
import {
  clampCoord,
  DESIGN_FRAME_GAP,
  fitGroupToMembers,
  growGroupToHold,
  placeFrame,
  refitGroups,
  type PlaceFrameInput,
} from "./placement.js";
import {
  DESIGN_CANVAS_LIMITS,
  isDesignContainer,
  type DesignCanvas,
  type DesignFrame,
} from "./schema.js";

/** A group made around an original and its first variant starts at the canvas's default group box, then fits them. */
const VARIANT_GROUP_BOX = { w: 640, h: 400 } as const;

export type AppVariantInput = {
  /** The new frame's id. */
  id: string;
  /** The id a new group around the original and the variant gets, when the original has none. */
  groupId: string;
  title: string;
  route: string;
  viewport: { width: number; height: number };
  scale: number;
  label?: string;
  createdBy: "aiden" | "person";
  /** Look fields to apply (a layout guide). */
  style?: Partial<DesignFrame>;
};

export type AppVariantRefusal = "locked" | "locked-group" | "page-full" | "canvas-full";

/** The frame a variant set hangs off: the app frame `frame.variantOf` names on its page, or `frame` itself. */
export function variantRootOf(doc: DesignCanvas, frame: DesignFrame): DesignFrame {
  if (frame.variantOf === undefined) return frame;
  const root = doc.frames.find(
    (entry) =>
      entry.id === frame.variantOf && entry.kind === "app" && entry.pageId === frame.pageId,
  );
  return root ?? frame;
}

/**
 * Places a variant of `original` (the set's root, as the caller decides):
 * right of the set, at the original's top, in its group, or in a new group
 * around both. A locked original or group, or a page or canvas without room
 * for the frame (and the new group), is refused and the document is unchanged.
 */
export function placeAppVariant(
  doc: DesignCanvas,
  original: DesignFrame,
  input: AppVariantInput,
): { doc: DesignCanvas; frameId: string } | { error: AppVariantRefusal } {
  if (original.locked) return { error: "locked" };
  const pageId = original.pageId;
  const group = original.groupId
    ? doc.frames.find(
        (entry) =>
          entry.id === original.groupId && isDesignContainer(entry.kind) && entry.pageId === pageId,
      )
    : undefined;
  if (group?.locked) return { error: "locked-group" };
  // The new group counts too, or the store would drop it on save.
  const adding = group ? 1 : 2;
  if (
    doc.frames.filter((entry) => entry.pageId === pageId).length + adding >
    DESIGN_CANVAS_LIMITS.framesPerPage
  )
    return { error: "page-full" };
  if (doc.frames.length + adding > DESIGN_CANVAS_LIMITS.frames) return { error: "canvas-full" };

  const set = doc.frames.filter(
    (entry) =>
      entry.pageId === pageId && (entry.id === original.id || entry.variantOf === original.id),
  );
  const at = {
    x: Math.max(...set.map((entry) => entry.x + entry.w)) + DESIGN_FRAME_GAP,
    y: original.y,
  };
  const frame: PlaceFrameInput = {
    kind: "app",
    title: input.title,
    pageId,
    ...appFrameBox(input.viewport, input.scale),
    createdBy: input.createdBy,
    appRoot: original.appRoot,
    route: input.route,
    viewport: { width: input.viewport.width, height: input.viewport.height },
    scale: input.scale,
    ...(input.label ? { label: input.label } : {}),
    variantOf: original.id,
    ...at,
    ...(group ? { groupId: group.id } : {}),
    ...input.style,
  };
  // The position is given, so the view placeFrame would centre in is unused.
  const placed = placeFrame(doc, frame, { x: at.x, y: at.y, w: 0, h: 0 }, () => input.id);
  if ("error" in placed) return { error: "canvas-full" };
  let next = refitGroups(placed.doc, [group?.id]);
  if (!group) {
    const members = new Set([original.id, input.id]);
    next = fitGroupToMembers(
      {
        ...next,
        frames: [
          ...next.frames.map((entry) =>
            members.has(entry.id) ? { ...entry, groupId: input.groupId } : entry,
          ),
          {
            id: input.groupId,
            kind: "group",
            title: (original.route ?? "/").slice(0, DESIGN_CANVAS_LIMITS.titleChars),
            pageId,
            x: original.x,
            y: original.y,
            w: VARIANT_GROUP_BOX.w,
            h: VARIANT_GROUP_BOX.h,
            createdBy: input.createdBy,
          },
        ],
      },
      input.groupId,
    );
  }
  return { doc: next, frameId: input.id };
}

/**
 * Moves an existing app frame into `original`'s set (5c, S332): sets its
 * `variantOf`, puts it right of the set at the original's top, and moves it
 * into the set's group or artboard, or into a new group of `groupId` around
 * both. A group the frame leaves is refitted. Joining the original to itself,
 * or a frame already in the set, is a no-op (`joined: false`). A locked
 * frame or original is refused `locked`; a locked set group, or a locked
 * group the frame would leave, `locked-group`; a page or canvas without room
 * for a new group, `page-full` or `canvas-full`. A refusal leaves the
 * document as it was. The caller applies the frame's own changes (title,
 * size, label, look) first, so the placement and the fit use its new size.
 * A frame the person placed is never moved (S370): it is refused `person`,
 * and stays where they put it.
 */
export function joinAppVariant(
  doc: DesignCanvas,
  original: DesignFrame,
  frameId: string,
  input: { groupId: string; createdBy: "aiden" | "person" },
): { doc: DesignCanvas; joined: boolean } | { error: AppVariantRefusal | "not-found" | "person" } {
  const frame = doc.frames.find((entry) => entry.id === frameId);
  if (!frame || frame.kind !== "app" || frame.pageId !== original.pageId)
    return { error: "not-found" };
  if (frame.id === original.id || frame.variantOf === original.id) return { doc, joined: false };
  if (frame.createdBy === "person") return { error: "person" };
  if (original.locked || frame.locked) return { error: "locked" };
  const pageId = original.pageId;
  const group = original.groupId
    ? doc.frames.find(
        (entry) =>
          entry.id === original.groupId && isDesignContainer(entry.kind) && entry.pageId === pageId,
      )
    : undefined;
  if (group?.locked) return { error: "locked-group" };
  const left =
    frame.groupId !== undefined && frame.groupId !== group?.id
      ? doc.frames.find((entry) => entry.id === frame.groupId)
      : undefined;
  if (left?.locked) return { error: "locked-group" };
  // The frame exists already; only a new group needs room.
  const adding = group ? 0 : 1;
  if (
    doc.frames.filter((entry) => entry.pageId === pageId).length + adding >
    DESIGN_CANVAS_LIMITS.framesPerPage
  )
    return { error: "page-full" };
  if (doc.frames.length + adding > DESIGN_CANVAS_LIMITS.frames) return { error: "canvas-full" };

  const set = doc.frames.filter(
    (entry) =>
      entry.id !== frame.id &&
      entry.pageId === pageId &&
      (entry.id === original.id || entry.variantOf === original.id),
  );
  const x = clampCoord(Math.max(...set.map((entry) => entry.x + entry.w)) + DESIGN_FRAME_GAP);
  const y = clampCoord(original.y);
  const groupId = group ? group.id : input.groupId;
  const { groupId: _old, ...rest } = frame;
  const moved: DesignFrame = { ...rest, variantOf: original.id, x, y, groupId };
  let next: DesignCanvas = {
    ...doc,
    frames: doc.frames.map((entry) => {
      if (entry.id === frame.id) return moved;
      // A set's group grows to hold the frame as placeFrame grows it; an artboard grows only down.
      if (group && entry.id === group.id) {
        const grown = growGroupToHold(entry, moved);
        return group.kind === "group" || grown.h === entry.h ? grown : { ...entry, h: grown.h };
      }
      return entry;
    }),
  };
  if (!group) {
    next = {
      ...next,
      frames: [
        ...next.frames.map((entry) =>
          entry.id === original.id ? { ...entry, groupId: input.groupId } : entry,
        ),
        {
          id: input.groupId,
          kind: "group",
          title: (original.route ?? "/").slice(0, DESIGN_CANVAS_LIMITS.titleChars),
          pageId,
          x: original.x,
          y: original.y,
          w: VARIANT_GROUP_BOX.w,
          h: VARIANT_GROUP_BOX.h,
          createdBy: input.createdBy,
        },
      ],
    };
    next = fitGroupToMembers(next, input.groupId);
  }
  next = refitGroups(syncConnectors(next), [group?.id, left?.id]);
  return { doc: next, joined: true };
}
