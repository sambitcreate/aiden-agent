// The composer's element chips (design mode v2 Phase 4a, S123, S145): the
// elements the person handed to Aiden with Inspect's Ask Aiden or ⇧-click,
// kept in memory per chat, at most 8, each with its crop picture. Nothing is
// stored on the canvas or in the chat, so a reload forgets them (§6.4.3).
//
// The store, not the canvas or the composer, owns them: the canvas unmounts on
// every chat switch and the composer remounts per chat, and neither should
// lose a chat's chips. They clear when design mode is confirmed off
// (`design-mode.ts`), when the chat moves to another workspace, when the chat
// is deleted or its draft discarded, and after a send that went.
//
// Phase 4b (S161, S180): a chip is an element, an error or a text edit, 8 of
// any kind per chat. A text edit of an element already queued replaces that
// chip in place, even at the cap, because the page went back to its source's
// words after every edit.
//
// Phase 5a (S226, S263): a drift chip for the other direction of the same
// token and variable replaces the first in place; a new consistency chip
// (Fix all) replaces the chat's one; a row's Add to chat merges its group in.
//
// Phase 5b (S242): a token chip for the same app root and token, or a second
// Draft DESIGN.md for one app root, is "already" (never a replacement, so the
// first press's value stays); both count toward the 8. Their adds take the
// chip ticket at the gesture like every other (S168).
//
// Phase 5c (S244, S250): a second directions chip for one app root and page
// is "already"; an adopt chip replaces the set original's earlier one in
// place, even at the cap, as a drift chip's other direction does.

import * as React from "react";
import type { Attachment } from "../lib/types";
import type { OffScaleGroup } from "../shared/design-canvas/consistency";
import {
  DESIGN_ELEMENT_CHIP_LIMITS,
  designElementsBlock,
  sameDesignChip,
  withConsistencyGroup,
  type DesignChip,
  type DesignConsistencyChip,
} from "../shared/design-canvas/element-chips";
import { fitDesignBlockAttachments, type DesignCommentCrop } from "./comment-tray-store";

type ChatChips = {
  workspaceId: string | undefined;
  chips: DesignChip[];
  crops: Map<string, DesignCommentCrop>;
};

const chats = new Map<string, ChatChips>();
const listeners = new Set<() => void>();
const EMPTY: readonly DesignChip[] = Object.freeze([]);

function changed(): void {
  for (const listener of listeners) listener();
}

function cropOf(dataUrl: string | undefined): DesignCommentCrop | null {
  const match = dataUrl
    ? /^data:(image\/png|image\/jpeg);base64,([A-Za-z0-9+/]+={0,2})$/u.exec(dataUrl)
    : null;
  return match ? { mimeType: match[1] as DesignCommentCrop["mimeType"], data: match[2]! } : null;
}

/** Sends in flight per chat: each forgets what it took, so a clear outlasts a failed send. */
type InFlight = { workspaceId: string | undefined; forget(): void };
const inFlight = new Map<string, Set<InFlight>>();

function forgetInFlight(chatId: string, keep: (send: InFlight) => boolean = () => false): void {
  const sends = inFlight.get(chatId);
  if (!sends) return;
  for (const send of [...sends]) if (!keep(send)) send.forget();
}

/**
 * Per chat, a count bumped by every clear and every workspace move. An add
 * that waited (a source lookup, a picture) brings the count it started
 * with, and is stale once the count has moved on.
 */
const generations = new Map<string, number>();
/** The last workspace each chat was seen in, so a move with no chips still counts. */
const seenWorkspaces = new Map<string, string>();

function bump(chatId: string): void {
  generations.set(chatId, (generations.get(chatId) ?? 0) + 1);
}

/** Taken before an add waits; pass it to `addDesignElementChip`. */
export type DesignElementChipTicket = { readonly generation: number };

export function designElementChipTicket(chatId: string): DesignElementChipTicket {
  return { generation: generations.get(chatId) ?? 0 };
}

function drop(chatId: string): void {
  bump(chatId);
  forgetInFlight(chatId);
  if (chats.delete(chatId)) changed();
}

/** Whether `chip` takes the place of `same`, the matching chip already queued, rather than being "already". */
function replaces(same: DesignChip, chip: DesignChip): boolean {
  // Token and draft chips never replace: the same one again is "already" (S242).
  // 5c (S250): an adopt chip for another direction of the same set original
  // takes the first one's place; a second Explore of one page is "already".
  if (
    chip.kind === "text-edit" ||
    chip.kind === "consistency" ||
    chip.kind === "adopt" ||
    chip.kind === "handoff"
  )
    return true;
  return chip.kind === "drift" && same.kind === "drift" && same.direction !== chip.direction;
}

/** What adding the chip would answer, without adding it: lets the canvas skip its picture for a refusal. */
export function designElementChipRoom(
  chatId: string,
  workspaceId: string,
  chip: DesignChip,
): "room" | "replace" | "already" | "full" {
  const entry = chats.get(chatId);
  // Chips from another workspace would be cleared by the add.
  if (!entry || (entry.workspaceId !== undefined && entry.workspaceId !== workspaceId))
    return "room";
  // A replacement comes before the cap (S180).
  const same = entry.chips.find((existing) => sameDesignChip(existing, chip));
  if (same) return replaces(same, chip) ? "replace" : "already";
  return entry.chips.length >= DESIGN_ELEMENT_CHIP_LIMITS.perChat ? "full" : "room";
}

/**
 * Adds a chip; "already" when the same chip is in the list, "replaced" when a
 * text edit took an earlier one's place (its crop with it), "full" at the cap,
 * and "stale" when a ticket was given and a clear or a workspace move came
 * after it was taken: that add changes nothing.
 */
export function addDesignElementChip(
  chatId: string,
  workspaceId: string,
  chip: DesignChip,
  cropDataUrl?: string,
  ticket?: DesignElementChipTicket,
): "added" | "already" | "replaced" | "full" | "stale" {
  if (ticket && ticket.generation !== (generations.get(chatId) ?? 0)) return "stale";
  // A send in flight from another workspace can't come back into this one,
  // even when the chat has no chips left to say which workspace it was in.
  forgetInFlight(
    chatId,
    (send) => send.workspaceId === undefined || send.workspaceId === workspaceId,
  );
  let entry = chats.get(chatId);
  if (entry && entry.workspaceId !== undefined && entry.workspaceId !== workspaceId) {
    // Chips from another workspace name frames this one doesn't have.
    drop(chatId);
    entry = undefined;
  }
  const same = entry ? entry.chips.findIndex((existing) => sameDesignChip(existing, chip)) : -1;
  if (entry && same >= 0) {
    const old = entry.chips[same]!;
    if (!replaces(old, chip)) return "already";
    entry.chips = entry.chips.map((existing, index) => (index === same ? chip : existing));
    entry.crops.delete(old.id);
    const crop = cropOf(cropDataUrl);
    if (crop) entry.crops.set(chip.id, crop);
    changed();
    return "replaced";
  }
  if (entry && entry.chips.length >= DESIGN_ELEMENT_CHIP_LIMITS.perChat) return "full";
  if (!entry) {
    entry = { workspaceId, chips: [], crops: new Map() };
    chats.set(chatId, entry);
  }
  entry.workspaceId = workspaceId;
  entry.chips = [...entry.chips, chip];
  const crop = cropOf(cropDataUrl);
  if (crop) entry.crops.set(chip.id, crop);
  changed();
  return "added";
}

/**
 * A row's Add to chat (S263): merges the group into the chat's consistency
 * chip in place, or adds one; "already" for a group it holds, "full" at 40
 * groups or, for a first group, at the cap of 8 chips; "stale" as for adds.
 */
export function addDesignConsistencyGroup(
  chatId: string,
  workspaceId: string,
  input: {
    id: string;
    pageId: string;
    group: OffScaleGroup;
    sources: string;
    titleOf(frameId: string): string;
  },
  ticket?: DesignElementChipTicket,
): "added" | "merged" | "already" | "full" | "stale" {
  if (ticket && ticket.generation !== (generations.get(chatId) ?? 0)) return "stale";
  const entry = chats.get(chatId);
  const sameWorkspace =
    entry !== undefined && (entry.workspaceId === undefined || entry.workspaceId === workspaceId);
  const current = sameWorkspace
    ? (entry.chips.find((chip) => chip.kind === "consistency") as DesignConsistencyChip | undefined)
    : undefined;
  const next = withConsistencyGroup(current ?? null, input);
  if (typeof next === "string") return next;
  if (current && entry) {
    entry.chips = entry.chips.map((chip) => (chip === current ? next : chip));
    changed();
    return "merged";
  }
  const added = addDesignElementChip(chatId, workspaceId, next, undefined, ticket);
  return added === "replaced" ? "merged" : added;
}

export function removeDesignElementChip(chatId: string, id: string): void {
  const entry = chats.get(chatId);
  if (!entry || !entry.chips.some((chip) => chip.id === id)) return;
  entry.chips = entry.chips.filter((chip) => chip.id !== id);
  entry.crops.delete(id);
  if (entry.chips.length === 0) chats.delete(chatId);
  changed();
}

export function clearDesignElementChips(chatId: string): void {
  drop(chatId);
}

/** Clears the chat's chips when both the stored and the observed workspace are known and differ (S145). */
export function noteDesignElementChipsWorkspace(
  chatId: string,
  workspaceId: string | undefined,
): void {
  if (workspaceId === undefined) return;
  const seen = seenWorkspaces.get(chatId);
  seenWorkspaces.set(chatId, workspaceId);
  // An add that started in the old workspace can't land in this one.
  if (seen !== undefined && seen !== workspaceId) bump(chatId);
  // A send in flight from another workspace can't put its chips back here.
  forgetInFlight(
    chatId,
    (send) => send.workspaceId === undefined || send.workspaceId === workspaceId,
  );
  const entry = chats.get(chatId);
  if (!entry) return;
  if (entry.workspaceId === undefined) entry.workspaceId = workspaceId;
  else if (entry.workspaceId !== workspaceId) drop(chatId);
}

export function useDesignElementChips(chatId: string): readonly DesignChip[] {
  return React.useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => chats.get(chatId)?.chips ?? EMPTY,
    () => EMPTY,
  );
}

/** The chips and crops a send would carry, without taking them, so the attachment fit and markSent can run first. */
export function peekDesignElementChips(
  chatId: string,
): { chips: readonly DesignChip[]; crops: ReadonlyMap<string, DesignCommentCrop> } | null {
  const entry = chats.get(chatId);
  return entry && entry.chips.length > 0 ? { chips: entry.chips, crops: entry.crops } : null;
}

/**
 * Takes exactly the peeked chips (by id) for a send, after the fit and markSent
 * succeeded. A chip added meanwhile stays in the store. `undo` puts back only
 * the taken chips, after any still there, up to the cap; `done` drops their crops.
 */
export function takeDesignElementChips(
  chatId: string,
  ids: readonly string[],
): { chips: readonly DesignChip[]; done(): void; undo(): void } | null {
  const entry = chats.get(chatId);
  if (!entry) return null;
  const wanted = new Set(ids);
  const taken = entry.chips.filter((chip) => wanted.has(chip.id));
  if (taken.length === 0) return null;
  const takenCrops = new Map(
    taken.flatMap((chip) =>
      entry.crops.has(chip.id) ? [[chip.id, entry.crops.get(chip.id)!] as const] : [],
    ),
  );
  const workspaceId = entry.workspaceId;
  entry.chips = entry.chips.filter((chip) => !wanted.has(chip.id));
  for (const chip of taken) entry.crops.delete(chip.id);
  if (entry.chips.length === 0) chats.delete(chatId);
  changed();
  let settled = false;
  const sends = inFlight.get(chatId) ?? new Set<InFlight>();
  inFlight.set(chatId, sends);
  const settle = () => {
    settled = true;
    takenCrops.clear();
    sends.delete(send);
    if (sends.size === 0 && inFlight.get(chatId) === sends) inFlight.delete(chatId);
  };
  // Cleared (chat deleted, design mode off, draft discarded) or moved meanwhile: undo puts nothing back.
  const send: InFlight = { workspaceId, forget: settle };
  sends.add(send);
  return {
    chips: taken,
    done() {
      settle();
    },
    undo() {
      if (settled) return;
      const crops = new Map(takenCrops);
      settle();
      let current = chats.get(chatId);
      // Chips the chat gathered in another workspace aren't merged with these.
      if (
        current &&
        current.workspaceId !== undefined &&
        workspaceId !== undefined &&
        current.workspaceId !== workspaceId
      )
        return;
      if (!current) {
        current = { workspaceId, chips: [], crops: new Map() };
        chats.set(chatId, current);
      }
      for (const chip of taken) {
        if (current.chips.length >= DESIGN_ELEMENT_CHIP_LIMITS.perChat) break;
        if (current.chips.some((existing) => sameDesignChip(existing, chip))) continue;
        current.chips = [...current.chips, chip];
        const crop = crops.get(chip.id);
        if (crop) current.crops.set(chip.id, crop);
      }
      if (current.chips.length === 0) chats.delete(chatId);
      changed();
    },
  };
}

/** "Design elements.txt" and a picture of each chip that fits, in the room the comments' attachments left (S123). */
export function designElementAttachments(input: {
  chips: readonly DesignChip[];
  crops: ReadonlyMap<string, DesignCommentCrop>;
  existing: readonly Attachment[];
  supportsImages: boolean;
  id: string;
}): Attachment[] | null {
  return fitDesignBlockAttachments({
    block: (pictures) => designElementsBlock(input.chips, pictures),
    items: input.chips.map((chip) => ({ id: chip.id, picture: input.crops.get(chip.id) })),
    existing: input.existing,
    supportsImages: input.supportsImages,
    id: input.id,
    textName: "Design elements.txt",
    textId: "elements",
    pictureName: (index, mimeType) =>
      `Design element ${index + 1}.${mimeType === "image/png" ? "png" : "jpg"}`,
    pictureId: (index) => `element-picture-${index + 1}`,
  });
}
