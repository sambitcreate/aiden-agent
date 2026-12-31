export const CHAT_CANCEL_ORIGINS = ["lifecycle", "user_stop"] as const;

export type ChatCancelOrigin = (typeof CHAT_CANCEL_ORIGINS)[number];

export interface ChatCancelOptions {
  /**
   * Caller opted in to taking back the unanswered user prompt when Stop lands
   * before any visible assistant output begins. Main suppresses the empty
   * cancelled assistant turn only when this flag is set and the cancelling
   * renderer document still owns the run when it settles.
   */
  takeBackOnEmpty?: boolean;
}

export function parseChatCancelOrigin(value: unknown): ChatCancelOrigin | null {
  return value === "lifecycle" || value === "user_stop" ? value : null;
}

export function parseChatCancelOptions(value: unknown): ChatCancelOptions | null {
  if (value === undefined) return {};
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  for (const key of Object.keys(record)) {
    if (key !== "takeBackOnEmpty") return null;
  }
  if (record.takeBackOnEmpty !== undefined && typeof record.takeBackOnEmpty !== "boolean") {
    return null;
  }
  return record.takeBackOnEmpty === true ? { takeBackOnEmpty: true } : {};
}

/** Only the visible Stop control may produce packaged-acceptance Stop evidence. */
export function isExplicitUserStop(value: unknown): value is "user_stop" {
  return value === "user_stop";
}
