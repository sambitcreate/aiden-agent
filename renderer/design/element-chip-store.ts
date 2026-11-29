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

import * as React from "react";
import type { Attachment } from "../lib/types";
import {
  DESIGN_ELEMENT_CHIP_LIMITS,
  designElementsBlock,
  sameElementChip,
  type DesignElementChip,
} from "../shared/design-canvas/element-chips";
import { fitDesignBlockAttachments, type DesignCommentCrop } from "./comment-tray-store";

type ChatChips = { workspaceId: string | undefined; chips: DesignElementChip[]; crops: Map<string, DesignCommentCrop> };

const chats = new Map<string, ChatChips>();
const listeners = new Set<() => void>();
const EMPTY: readonly DesignElementChip[] = Object.freeze([]);

function changed(): void {
  for (const listener of listeners) listener();
}

function cropOf(dataUrl: string | undefined): DesignCommentCrop | null {
  const match = dataUrl ? /^data:(image\/png|image\/jpeg);base64,([A-Za-z0-9+/]+={0,2})$/u.exec(dataUrl) : null;
  return match ? { mimeType: match[1] as DesignCommentCrop["mimeType"], data: match[2]! } : null;
}

function drop(chatId: string): void {
  if (chats.delete(chatId)) changed();
}

/** Adds a chip; "already" when the same frame and selector is in the list, "full" at the cap. */
export function addDesignElementChip(chatId: string, workspaceId: string, chip: DesignElementChip, cropDataUrl?: string): "added" | "already" | "full" {
  let entry = chats.get(chatId);
  if (entry && entry.workspaceId !== undefined && entry.workspaceId !== workspaceId) {
    // Chips from another workspace name frames this one doesn't have.
    chats.delete(chatId);
    entry = undefined;
  }
  if (entry?.chips.some((existing) => sameElementChip(existing, chip))) return "already";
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
export function noteDesignElementChipsWorkspace(chatId: string, workspaceId: string | undefined): void {
  const entry = chats.get(chatId);
  if (!entry || workspaceId === undefined) return;
  if (entry.workspaceId === undefined) entry.workspaceId = workspaceId;
  else if (entry.workspaceId !== workspaceId) drop(chatId);
}

export function useDesignElementChips(chatId: string): readonly DesignElementChip[] {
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
export function peekDesignElementChips(chatId: string): { chips: readonly DesignElementChip[]; crops: ReadonlyMap<string, DesignCommentCrop> } | null {
  const entry = chats.get(chatId);
  return entry && entry.chips.length > 0 ? { chips: entry.chips, crops: entry.crops } : null;
}

/**
 * Takes exactly the peeked chips (by id) for a send, after the fit and markSent
 * succeeded. A chip added meanwhile stays in the store. `undo` puts back only
 * the taken chips, after any still there, up to the cap; `done` drops their crops.
 */
export function takeDesignElementChips(chatId: string, ids: readonly string[]): { chips: readonly DesignElementChip[]; done(): void; undo(): void } | null {
  const entry = chats.get(chatId);
  if (!entry) return null;
  const wanted = new Set(ids);
  const taken = entry.chips.filter((chip) => wanted.has(chip.id));
  if (taken.length === 0) return null;
  const takenCrops = new Map(taken.flatMap((chip) => (entry.crops.has(chip.id) ? [[chip.id, entry.crops.get(chip.id)!] as const] : [])));
  const workspaceId = entry.workspaceId;
  entry.chips = entry.chips.filter((chip) => !wanted.has(chip.id));
  for (const chip of taken) entry.crops.delete(chip.id);
  if (entry.chips.length === 0) chats.delete(chatId);
  changed();
  let settled = false;
  return {
    chips: taken,
    done() {
      settled = true;
      takenCrops.clear();
    },
    undo() {
      if (settled) return;
      settled = true;
      let current = chats.get(chatId);
      if (!current) {
        current = { workspaceId, chips: [], crops: new Map() };
        chats.set(chatId, current);
      }
      for (const chip of taken) {
        if (current.chips.length >= DESIGN_ELEMENT_CHIP_LIMITS.perChat) break;
        if (current.chips.some((existing) => sameElementChip(existing, chip))) continue;
        current.chips = [...current.chips, chip];
        const crop = takenCrops.get(chip.id);
        if (crop) current.crops.set(chip.id, crop);
      }
      if (current.chips.length === 0) chats.delete(chatId);
      changed();
    },
  };
}

/** "Design elements.txt" and a picture of each chip that fits, in the room the comments' attachments left (S123). */
export function designElementAttachments(input: {
  chips: readonly DesignElementChip[];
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
    pictureName: (index, mimeType) => `Design element ${index + 1}.${mimeType === "image/png" ? "png" : "jpg"}`,
    pictureId: (index) => `element-picture-${index + 1}`,
  });
}
