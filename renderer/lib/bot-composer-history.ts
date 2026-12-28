import { BOT_FAILED_TURN_TEXT, isSilentReply, type BotTranscriptEntry } from "../shared/bot-live";
import {
  formatHistoryPromptPreview,
  formatHistoryReplyPreview,
  type ComposerHistoryEntry,
  type ComposerHistoryReplyStatus,
} from "./composer-history";

function isBotTurnBoundary(entry: BotTranscriptEntry): boolean {
  if (
    entry.type === "user" ||
    entry.type === "routine" ||
    entry.type === "notice" ||
    entry.type === "bot_message"
  ) {
    return true;
  }
  if (
    entry.type === "peer" &&
    entry.direction === "received" &&
    (entry.messageKind === "request" ||
      entry.messageKind === "question" ||
      entry.messageKind === "result")
  ) {
    return true;
  }
  return false;
}

/**
 * Extracts person-authored prompt history (oldest → newest) from a Bot transcript,
 * pairing each prompt with the Bot's following assistant reply preview.
 */
export function composerHistoryFromBotEntries(
  entries: readonly BotTranscriptEntry[],
): ComposerHistoryEntry[] {
  const result: ComposerHistoryEntry[] = [];
  for (let index = 0; index < entries.length; index += 1) {
    const entry = entries[index]!;
    if (entry.type !== "user" || entry.text.trim().length === 0) continue;

    let replyStatus: ComposerHistoryReplyStatus = "pending";
    let replyPreview: string | undefined;
    let lastAssistant: Extract<BotTranscriptEntry, { type: "assistant" }> | undefined;
    let lastFailedTurn: Extract<BotTranscriptEntry, { type: "failed_turn" }> | undefined;
    let lastNonEmptyText = "";
    let stopped = false;
    let sharedImages = 0;
    const touchedFiles: string[] = [];
    let hasLaterTurn = false;

    for (let cursor = index + 1; cursor < entries.length; cursor += 1) {
      const next = entries[cursor]!;
      if (isBotTurnBoundary(next)) {
        hasLaterTurn = true;
        break;
      }
      if (next.type === "failed_turn") {
        lastFailedTurn = next;
        stopped = false;
        continue;
      }
      if (next.type === "shared_image") {
        sharedImages += 1;
        continue;
      }
      if (next.type === "file") {
        touchedFiles.push(next.path);
        continue;
      }
      if (next.type === "tool_result") {
        if (next.status === "stopped") stopped = true;
        continue;
      }
      if (next.type !== "assistant") continue;
      lastAssistant = next;
      if (next.stopReason === "aborted") {
        stopped = true;
      } else {
        stopped = false;
      }
      const trimmed = next.text.trim();
      if (trimmed.length > 0 && !isSilentReply(trimmed)) {
        lastNonEmptyText = next.text;
      }
    }

    if (
      lastFailedTurn ||
      (lastAssistant &&
        (lastAssistant.stopReason === "error" || Boolean(lastAssistant.errorMessage)))
    ) {
      replyStatus = "failed";
      const source =
        lastFailedTurn?.errorMessage?.trim() ||
        lastNonEmptyText.trim() ||
        lastAssistant?.errorMessage?.trim() ||
        BOT_FAILED_TURN_TEXT;
      const formatted = formatHistoryReplyPreview(source);
      if (formatted) replyPreview = formatted;
    } else if (lastNonEmptyText) {
      replyStatus = "answered";
      replyPreview = formatHistoryReplyPreview(lastNonEmptyText);
    } else if (stopped) {
      replyStatus = "stopped";
    } else if (sharedImages > 0) {
      replyStatus = "answered";
      replyPreview = sharedImages === 1 ? "Shared an image" : `Shared ${sharedImages} images`;
    } else if (touchedFiles.length > 0) {
      replyStatus = "answered";
      replyPreview =
        touchedFiles.length === 1
          ? `Updated ${touchedFiles[0]}`
          : `Updated ${touchedFiles.length} files`;
    } else if (hasLaterTurn) {
      replyStatus = "none";
    }

    result.push({
      id: entry.id,
      prompt: entry.text,
      promptPreview: formatHistoryPromptPreview(entry.text),
      ...(replyPreview ? { replyPreview } : {}),
      replyStatus,
      ...(entry.at !== undefined ? { createdAt: entry.at } : {}),
      ...(entry.imageCount > 0 ? { attachmentCount: entry.imageCount } : {}),
    });
  }
  return result;
}
