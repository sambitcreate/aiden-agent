// The composer chips for a page's directions (design mode v2 Phase 5c, S244,
// S250): Explore 3 directions adds a directions chip for the set's original,
// and the Adopt dialog's Ask Aiden to adopt adds an adopt chip naming the
// direction and main's refusal code. Neither sends anything.
//
// Each add is synchronous, as 5a's `consistency-chips.ts` is: the chip ticket
// is taken at the gesture and used at once, so a clear the same moment wins
// (S168). Which frame is the original and which a direction comes from the
// stored document (S245), and so do every route and title (S149); the page
// decides nothing here. An app root or route that isn't a valid one is
// "not-found", so a chip always fits an app route key.

import { toast } from "../components/ui";
import type { DesignAdoptRefusal } from "../lib/ipc";
import { directionOf } from "../shared/design-canvas/app-directions";
import { appRouteFrom, isAppRoot } from "../shared/design-canvas/app-frame";
import { variantRootOf } from "../shared/design-canvas/app-variants";
import {
  designChipLabel,
  designChipLabels,
  type DesignAdoptChip,
  type DesignChip,
  type DesignDirectionsChip,
} from "../shared/design-canvas/element-chips";
import type { DesignCanvas, DesignFrame } from "../shared/design-canvas/schema";
import {
  addDesignElementChip,
  designElementChipTicket,
  peekDesignElementChips,
} from "./element-chip-store";

const FULL_MESSAGE = "Your message already has 8 elements. Remove one to add another.";

type Target = {
  chatId: string;
  workspaceId: string;
  doc: DesignCanvas;
  frameId: string;
  announce(text: string): void;
};

/** The chip's label as its row shows it, so a numbered duplicate is announced by the name its button has. */
function labelInRow(chatId: string, chip: DesignChip): string {
  const chips = peekDesignElementChips(chatId)?.chips ?? [];
  const index = chips.findIndex((entry) => entry.id === chip.id);
  return index === -1 ? designChipLabel(chip) : designChipLabels(chips)[index]!;
}

/** A live app frame's app root and route, when both are valid ones; null otherwise. */
function appPlace(frame: DesignFrame): { appRoot: string; route: string } | null {
  if (frame.kind !== "app") return null;
  const appRoot = frame.appRoot ?? ".";
  const route = appRouteFrom(frame.route);
  return isAppRoot(appRoot) && route !== null ? { appRoot, route } : null;
}

/** Says what the add did, once; a full message is also shown, as consistency-chips.ts does. */
function announceAnswer(
  target: Target,
  chip: DesignChip,
  answer: "added" | "already" | "replaced" | "full",
): void {
  if (answer === "full") {
    target.announce(FULL_MESSAGE);
    toast.info(FULL_MESSAGE);
    return;
  }
  const label = labelInRow(target.chatId, chip);
  if (answer === "already") target.announce(`${label} is already in your message`);
  else if (answer === "replaced") target.announce(`Replaced the earlier Adopt chip with ${label}`);
  else target.announce(`Added ${label} to your message`);
}

/**
 * Explore 3 directions (S244): a directions chip for the frame's set original
 * (`variantRootOf`), with the document's route and title. A second press for
 * the same app root and page path is "already".
 */
export function addExploreChip(
  target: Target,
): "added" | "already" | "full" | "stale" | "not-found" {
  const ticket = designElementChipTicket(target.chatId);
  const frame = target.doc.frames.find((entry) => entry.id === target.frameId);
  if (!frame) return "not-found";
  const original = variantRootOf(target.doc, frame);
  const place = appPlace(original);
  if (!place) return "not-found";
  const chip: DesignDirectionsChip = {
    kind: "directions",
    id: crypto.randomUUID(),
    appRoot: place.appRoot,
    frameId: original.id,
    route: place.route,
    title: original.title,
  };
  const added = addDesignElementChip(target.chatId, target.workspaceId, chip, undefined, ticket);
  if (added === "stale") return "stale";
  // A directions chip is never a replacement: the same page again is "already".
  const answer = added === "replaced" ? "already" : added;
  announceAnswer(target, chip, answer);
  return answer;
}

/**
 * Ask Aiden to adopt (S250): an adopt chip for the frame, which must be a
 * direction by the document (S245), carrying main's refusal code. Another
 * direction of the same original replaces the earlier adopt chip.
 */
export function addAdoptChip(
  target: Target & { reason: DesignAdoptRefusal },
): "added" | "replaced" | "full" | "stale" | "not-found" {
  const ticket = designElementChipTicket(target.chatId);
  const found = directionOf(target.doc, target.frameId);
  if (!found) return "not-found";
  const original = appPlace(found.original);
  const direction = appPlace(found.direction);
  if (!original || !direction || original.appRoot !== direction.appRoot) return "not-found";
  const chip: DesignAdoptChip = {
    kind: "adopt",
    id: crypto.randomUUID(),
    appRoot: original.appRoot,
    original: { frameId: found.original.id, route: original.route },
    direction: { frameId: found.direction.id, route: direction.route, n: found.n },
    reason: target.reason,
  };
  const added = addDesignElementChip(target.chatId, target.workspaceId, chip, undefined, ticket);
  if (added === "stale") return "stale";
  // The same direction again replaces too, so its reason is the newest.
  const answer = added === "already" ? "replaced" : added;
  announceAnswer(target, chip, answer);
  return answer;
}
