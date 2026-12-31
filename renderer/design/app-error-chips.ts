// Fix with Aiden (design mode v2 Phase 4b, S161, S180, N3): an error chip in
// the composer, from a frame's error card or the status chip's menu.
//
// The chip ticket is taken synchronously at the press, before the log read is
// awaited, so a clear (design mode off, the message sent) or a workspace move
// in between makes the add stale: it then adds, says and counts nothing.

import { toast } from "../components/ui";
import { designAppApi, designCanvasApi } from "../lib/ipc-design";
import { DESIGN_APP_LOG_LINES, lastLogLines } from "../shared/design-app";

/**
 * A crashed app's last output lines for an error card or chip (Phase 4b,
 * S160, S188), over `designApp:logs` as it is: one read from the run's start,
 * and only when that didn't reach the end, one more of the last 16 KiB. The
 * lines are cleaned and redacted by `lastLogLines`.
 */
export async function readLastLogLines(chatId: string, appRoot: string): Promise<string[]> {
  const first = await designAppApi.logs(chatId, appRoot, { after: 0 });
  if (first.next >= first.end)
    return lastLogLines(first.text, { fromMiddle: first.truncated || first.from > 0 });
  const second = await designAppApi.logs(chatId, appRoot, {
    after: Math.max(0, first.end - DESIGN_APP_LOG_LINES.totalBytes),
    ...(first.run !== undefined ? { run: first.run } : {}),
  });
  return lastLogLines(second.text, { fromMiddle: second.truncated || second.from > 0 });
}
import type { DesignErrorChip } from "../shared/design-canvas/element-chips";
import {
  addDesignElementChip,
  designElementChipRoom,
  designElementChipTicket,
} from "./element-chip-store";

export const ERROR_CHIP_ADDED = "Added the error to your message";
const ALREADY = "Already in your message";
const FULL_MESSAGE = "Your message already has 8 elements. Remove one to add another.";

export type ErrorChipFields = Omit<DesignErrorChip, "kind" | "id" | "logs">;

/**
 * Adds one error chip. `logs` names the crashed app whose last output it
 * carries (never an attached server's: Aiden can't see that output).
 */
export async function addErrorChip(input: {
  chatId: string;
  workspaceId: string;
  chip: ErrorChipFields;
  logs?: { appRoot: string };
  announce(text: string): void;
}): Promise<void> {
  const { chatId, workspaceId, announce } = input;
  const ticket = designElementChipTicket(chatId);
  const chip: DesignErrorChip = { ...input.chip, kind: "error", id: crypto.randomUUID() };
  const refuse = (answer: "already" | "full" | "replace" | "replaced") => {
    if (answer === "full") {
      announce(FULL_MESSAGE);
      toast.info(FULL_MESSAGE);
      return;
    }
    announce(ALREADY);
  };
  // A refusal reads no logs; the add checks again after the read.
  const room = designElementChipRoom(chatId, workspaceId, chip);
  if (room !== "room") {
    refuse(room);
    return;
  }
  if (input.logs) {
    const lines = await readLastLogLines(chatId, input.logs.appRoot).catch(() => [] as string[]);
    if (designElementChipTicket(chatId).generation !== ticket.generation) return;
    if (lines.length > 0) chip.logs = lines;
  }
  const added = addDesignElementChip(chatId, workspaceId, chip, undefined, ticket);
  if (added === "stale") return;
  if (added !== "added") {
    refuse(added);
    return;
  }
  void designCanvasApi.designPointUsed(chatId, "ask").catch(() => undefined);
  announce(ERROR_CHIP_ADDED);
}
