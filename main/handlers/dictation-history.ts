// IPC for Settings → Voice → Dictation → History. Main-window only: the pill
// and other windows can never read or change saved dictations.

import type { DictationHistoryItem } from "../../renderer/shared/dictation-history.js";
import {
  isDictationHistoryId,
  type DictationHistoryStore,
} from "../services/dictation-history-core.js";

export interface DictationHistoryHandlerDeps<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  /** Throws unless the sender is the main window's current document. */
  requireMainWindow(event: Event): void;
  store: () => Pick<
    DictationHistoryStore,
    "list" | "readAudio" | "setStarred" | "delete" | "clear"
  >;
  retry: (id: unknown, decodedWav?: unknown) => Promise<string>;
}

function requireId(value: unknown): string {
  if (!isDictationHistoryId(value)) throw new Error("Invalid dictation history id.");
  return value;
}

export function registerDictationHistoryHandlers<Event>(
  deps: DictationHistoryHandlerDeps<Event>,
): void {
  const handle = (channel: string, handler: (...args: unknown[]) => unknown) =>
    deps.handle(channel, (event, ...args) => {
      deps.requireMainWindow(event);
      return handler(...args);
    });
  handle("dictation:historyList", (): Promise<DictationHistoryItem[]> => deps.store().list());
  handle("dictation:historyAudio", async (id) => {
    const audio = await deps.store().readAudio(requireId(id));
    return audio ? { bytes: audio.bytes, mimeType: audio.mimeType } : null;
  });
  handle("dictation:historyRetry", (id, decodedWav) => deps.retry(requireId(id), decodedWav));
  handle("dictation:historyStar", (id, starred) => {
    if (typeof starred !== "boolean") throw new Error("Invalid star value.");
    return deps.store().setStarred(requireId(id), starred);
  });
  handle("dictation:historyDelete", (id) => deps.store().delete(requireId(id)));
  handle("dictation:historyClear", () => deps.store().clear());
}
