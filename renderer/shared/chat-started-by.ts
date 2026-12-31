// What started this chat (docs/plans/proactive-aiden-plan.md, Phase 5, and
// docs/plans/bots-start-chats-plan.md).
//
// A chat started by another chat through `child_chats` records its lead here,
// and so does a chat a Bot started (`kind: "bot"`, whose `chatId` is the
// Bot's own conversation, the lead the link store and audience use). Main
// writes it once, when the chat is created; it is display and policy
// provenance, parsed strictly like `forkedFrom`: anything but the exact shape
// is dropped, never repaired.

export type ChatStartedByV1 =
  | {
      version: 1;
      kind: "chat";
      /** The lead chat that started this one. */
      chatId: string;
      /** Epoch milliseconds. */
      at: number;
    }
  | {
      version: 1;
      kind: "bot";
      /** The Bot that started this chat. */
      botId: string;
      /** The Bot's own conversation, which leads this chat. */
      chatId: string;
      /** Epoch milliseconds. */
      at: number;
    };

const SAFE_CHAT_ID = /^[A-Za-z0-9._:-]{1,128}$/u;
const SAFE_BOT_ID = /^[A-Za-z0-9._:-]{1,160}$/u;

function hasExactly(record: Record<string, unknown>, keys: readonly string[]): boolean {
  const own = Object.keys(record);
  return own.length === keys.length && keys.every((key) => own.includes(key));
}

export function parseChatStartedByV1(value: unknown): ChatStartedByV1 | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (record.version !== 1) return undefined;
  if (typeof record.chatId !== "string" || !SAFE_CHAT_ID.test(record.chatId)) return undefined;
  if (typeof record.at !== "number" || !Number.isSafeInteger(record.at) || record.at < 0)
    return undefined;
  if (record.kind === "chat" && hasExactly(record, ["version", "kind", "chatId", "at"])) {
    return { version: 1, kind: "chat", chatId: record.chatId, at: record.at };
  }
  if (
    record.kind === "bot" &&
    hasExactly(record, ["version", "kind", "botId", "chatId", "at"]) &&
    typeof record.botId === "string" &&
    SAFE_BOT_ID.test(record.botId)
  ) {
    return { version: 1, kind: "bot", botId: record.botId, chatId: record.chatId, at: record.at };
  }
  return undefined;
}
