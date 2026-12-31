// The composer chip for one-click "Implement & open PR" handoff (H8):
// gathers the selected frame's metadata, Ready for Dev status (including any
// staleness reasons), DESIGN.md styles-frame presence, and unresolved frame
// comments into a DesignHandoffChip in the composer. Never sends anything,
// never mutates git state, and never bypasses normal chat approvals.

import { toast } from "../components/ui";
import { appRouteFrom, isAppRoot } from "../shared/design-canvas/app-frame";
import {
  DESIGN_HANDOFF_CHIP_LIMITS,
  designChipLabel,
  designChipLabels,
  type DesignChip,
  type DesignHandoffChip,
  type DesignHandoffComment,
} from "../shared/design-canvas/element-chips";
import { pageText } from "../shared/design-canvas/page-text";
import { canMarkReadyForDev, readyForDevStatus } from "../shared/design-canvas/ready-for-dev";
import { stylesFrameOn, type DesignCanvas, type DesignFrame } from "../shared/design-canvas/schema";
import {
  addDesignElementChip,
  designElementChipTicket,
  peekDesignElementChips,
} from "./element-chip-store";

const FULL_MESSAGE = "Your message already has 8 elements. Remove one to add another.";

export type AddHandoffChipTarget = {
  chatId: string;
  workspaceId: string;
  doc: DesignCanvas;
  frameId: string;
  /** Wall-clock epoch ms of the frame's last live reload / file save, if known. */
  lastSavedAtMs?: number | null;
  announce(text: string): void;
};

function labelInRow(chatId: string, chip: DesignChip): string {
  const chips = peekDesignElementChips(chatId)?.chips ?? [];
  const index = chips.findIndex((entry) => entry.id === chip.id);
  return index === -1 ? designChipLabel(chip) : designChipLabels(chips)[index]!;
}

function unresolvedCommentsFor(
  doc: DesignCanvas,
  frameId: string,
  chatId: string,
): DesignHandoffComment[] {
  const entries = (doc.comments ?? []).filter(
    (comment) =>
      comment.frameId === frameId && comment.chatId === chatId && comment.state !== "resolved",
  );
  const sorted = [...entries].sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));
  return sorted.slice(0, DESIGN_HANDOFF_CHIP_LIMITS.comments).map((comment) => ({
    commentId: comment.id,
    state: comment.state === "sent" ? "sent" : "open",
    note: pageText(comment.note, DESIGN_HANDOFF_CHIP_LIMITS.commentNote) ?? "",
    ...(comment.anchor?.selector ? { selector: comment.anchor.selector } : {}),
    ...(comment.anchor?.sourcePath ? { source: comment.anchor.sourcePath } : {}),
  }));
}

function handoffLocationOf(
  frame: DesignFrame,
): Partial<
  Pick<DesignHandoffChip, "appRoot" | "route" | "componentFile" | "exportName" | "file">
> | null {
  if (frame.kind === "app") {
    const appRoot = frame.appRoot ?? ".";
    const route = appRouteFrom(frame.route);
    if (!isAppRoot(appRoot) || route === null) return null;
    return { appRoot, route };
  }
  if (frame.kind === "component") {
    const appRoot = frame.appRoot ?? ".";
    if (!isAppRoot(appRoot) || !frame.componentFile || !frame.exportName) return null;
    return { appRoot, componentFile: frame.componentFile, exportName: frame.exportName };
  }
  if (frame.kind === "file") {
    if (!frame.path) return null;
    return { file: frame.path };
  }
  return null;
}

/**
 * Adds or updates an "Implement & open PR" handoff chip for `frameId` in the
 * chat composer. Returns `"added"` or `"replaced"` when the composer should
 * take focus, `"full"` when the 8-chip cap blocks a new frame, `"stale"` when
 * a clear/workspace move raced, or `"not-found"` when the frame isn't eligible.
 */
export function addHandoffChip(
  target: AddHandoffChipTarget,
): "added" | "replaced" | "full" | "stale" | "not-found" {
  const ticket = designElementChipTicket(target.chatId);
  const frame = target.doc.frames.find((entry) => entry.id === target.frameId);
  if (!frame || !canMarkReadyForDev(frame.kind)) return "not-found";
  const location = handoffLocationOf(frame);
  if (!location) return "not-found";
  const unresolvedCount = (target.doc.comments ?? []).filter(
    (comment) =>
      comment.frameId === frame.id &&
      comment.chatId === target.chatId &&
      comment.state !== "resolved",
  ).length;
  const comments = unresolvedCommentsFor(target.doc, frame.id, target.chatId);
  const status = readyForDevStatus(frame, {
    ...(target.lastSavedAtMs !== undefined ? { lastSavedAtMs: target.lastSavedAtMs } : {}),
    openComments: unresolvedCount,
  });
  const appRoot =
    frame.kind === "app" || frame.kind === "component" ? (frame.appRoot ?? ".") : undefined;
  const hasStylesFrame =
    appRoot !== undefined && stylesFrameOn(target.doc, frame.pageId, appRoot) !== undefined;
  const chip: DesignHandoffChip = {
    kind: "handoff",
    id: crypto.randomUUID(),
    frameId: frame.id,
    frameTitle: frame.title,
    frameKind: frame.kind as "app" | "component" | "file",
    ...location,
    ...(frame.viewport
      ? { viewport: { width: frame.viewport.width, height: frame.viewport.height } }
      : {}),
    ...(frame.kind === "file" && frame.designWidth !== undefined
      ? { designWidth: frame.designWidth }
      : {}),
    look: (frame.kind === "file" ? frame.dark : frame.colorScheme === "dark") ? "dark" : "light",
    readyState: status.state === "none" ? "draft" : status.state,
    ...(status.state !== "none" ? { markedAt: status.markedAt, markedBy: status.markedBy } : {}),
    ...(status.state === "stale" && status.reasons.length > 0
      ? { staleReasons: status.reasons }
      : {}),
    ...(hasStylesFrame ? { hasStylesFrame: true } : {}),
    ...(unresolvedCount > 0 ? { unresolvedComments: unresolvedCount } : {}),
    ...(comments.length > 0 ? { comments } : {}),
  };
  const added = addDesignElementChip(target.chatId, target.workspaceId, chip, undefined, ticket);
  if (added === "stale") return "stale";
  if (added === "full") {
    target.announce(FULL_MESSAGE);
    toast.info(FULL_MESSAGE);
    return "full";
  }
  const answer = added === "already" ? "replaced" : added;
  const label = labelInRow(target.chatId, chip);
  target.announce(
    answer === "replaced" ? `Updated ${label} in your message` : `Added ${label} to your message`,
  );
  return answer;
}
