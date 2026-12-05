// The Checks tab's ways to hand drift to Aiden (design mode v2 Phase 5a, S226,
// S263): Update code and Update DESIGN.md add a drift chip, Fix all with
// Aiden adds the chat's one consistency chip, and a row's Add to chat merges
// that group into it.
//
// Each add is synchronous: the chip ticket is taken at the click and used at
// once, so a clear the same moment wins. None of them reports
// `design_point_used` (S227): drift chips are counted by
// `design_drift_checked` only.

import { toast } from "../components/ui";
import type {
  ConsistencyDrift,
  ConsistencyResults,
  OffScaleGroup,
} from "../shared/design-canvas/consistency";
import {
  consistencyChipFrom,
  designChipLabel,
  designChipLabels,
  type DesignChip,
  type DesignDriftChip,
} from "../shared/design-canvas/element-chips";
import {
  addDesignConsistencyGroup,
  addDesignElementChip,
  designElementChipTicket,
  peekDesignElementChips,
} from "./element-chip-store";
import { PROPERTY_WORDS } from "./design-consistency-panel";

const ALREADY = "Already in your message";
const FULL_MESSAGE = "Your message already has 8 elements. Remove one to add another.";
const GROUPS_FULL =
  "Your message already has 40 values from this check. Send it, or use Fix all with Aiden.";

type Target = { chatId: string; workspaceId: string; announce(text: string): void };

function refuse(target: Target, answer: "already" | "full", message = FULL_MESSAGE): void {
  if (answer === "already") {
    target.announce(ALREADY);
    return;
  }
  // The person sees the refusal as well as hears it.
  target.announce(message);
  toast.info(message);
}

/** Update code or Update DESIGN.md on a drift row. The other direction for the same drift (S280: token, variable and values) replaces the first. */
export function addDriftChip(
  target: Target & { drift: ConsistencyDrift; direction: DesignDriftChip["direction"] },
): void {
  const ticket = designElementChipTicket(target.chatId);
  const { drift } = target;
  const chip: DesignDriftChip = {
    kind: "drift",
    id: crypto.randomUUID(),
    appRoot: drift.appRoot,
    direction: target.direction,
    token: drift.token,
    designValue: drift.designValue,
    cssVar: drift.cssVar,
    liveValue: drift.liveValue,
    designMdPath: drift.designMdPath,
  };
  const added = addDesignElementChip(target.chatId, target.workspaceId, chip, undefined, ticket);
  if (added === "stale") return;
  if (added === "already" || added === "full") {
    refuse(target, added);
    return;
  }
  target.announce(`Added ${labelInRow(target.chatId, chip)} to your message`);
}

/** The chip's label as its row shows it (S283), so a split drift is announced by its value. */
function labelInRow(chatId: string, chip: DesignChip): string {
  const chips = peekDesignElementChips(chatId)?.chips ?? [];
  const index = chips.findIndex((entry) => entry.id === chip.id);
  return index === -1 ? designChipLabel(chip) : designChipLabels(chips)[index]!;
}

/** Fix all with Aiden: every group and drift of the check, replacing the chat's earlier consistency chip. */
export function addFixAllChip(
  target: Target & {
    pageId: string;
    results: ConsistencyResults;
    titleOf(frameId: string): string;
  },
): void {
  const ticket = designElementChipTicket(target.chatId);
  const chip = consistencyChipFrom({
    id: crypto.randomUUID(),
    pageId: target.pageId,
    results: target.results,
    titleOf: target.titleOf,
  });
  const added = addDesignElementChip(target.chatId, target.workspaceId, chip, undefined, ticket);
  if (added === "stale") return;
  if (added === "already" || added === "full") {
    refuse(target, added);
    return;
  }
  target.announce(`Added ${designChipLabel(chip)} to your message`);
}

/** A row's Add to chat (S263): that group, merged into the chat's consistency chip. */
export function addConsistencyRow(
  target: Target & {
    pageId: string;
    group: OffScaleGroup;
    sources: string;
    titleOf(frameId: string): string;
  },
): void {
  const ticket = designElementChipTicket(target.chatId);
  const { group } = target;
  const answer = addDesignConsistencyGroup(
    target.chatId,
    target.workspaceId,
    {
      id: crypto.randomUUID(),
      pageId: target.pageId,
      group,
      sources: target.sources,
      titleOf: target.titleOf,
    },
    ticket,
  );
  if (answer === "stale") return;
  if (answer === "already") {
    refuse(target, "already");
    return;
  }
  if (answer === "full") {
    // Past 40 groups the chip is full; with no chip yet, the message is.
    refuse(target, "full", hasConsistencyChip(target.chatId) ? GROUPS_FULL : FULL_MESSAGE);
    return;
  }
  target.announce(`Added ${group.value} ${PROPERTY_WORDS[group.property]} to your message`);
}

function hasConsistencyChip(chatId: string): boolean {
  return peekDesignElementChips(chatId)?.chips.some((chip) => chip.kind === "consistency") === true;
}
