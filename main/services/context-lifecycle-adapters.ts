import type { CompactionEngine } from "../../renderer/shared/compaction.js";
import type { ContextLifecycleService } from "./context-lifecycle-service.js";

/** Production desktop boundary: renderer identity owns admission and cancellation. */
export function compactDesktopChat(
  service: ContextLifecycleService,
  chatId: string,
  ownerDocumentId: string,
  engine?: CompactionEngine,
) {
  return service.compactChat(
    chatId,
    { kind: "desktop", ownerId: ownerDocumentId },
    "operator",
    engine,
  );
}

export function cancelDesktopCompaction(
  service: ContextLifecycleService,
  chatId: string,
  ownerDocumentId: string,
): boolean {
  return service.cancelChat(chatId, ownerDocumentId);
}
