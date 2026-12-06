import type { GoalWindowView } from "../services/goal/goal-window-rounds.js";

export const GOAL_GET_CHANNEL = "chats:goal:get";
export const GOAL_PROPOSAL_CHANNEL = "chats:goal:proposal";
export const GOAL_VIEW_CHANNEL = "chats:goal:view";

export function parseGoalRecord(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Invalid request.");
  return value as Record<string, unknown>;
}

export function parseGoalChatId(value: unknown): string {
  if (typeof value !== "string" || !value || value.length > 200) throw new Error("Invalid chat.");
  return value;
}

export function parseGoalToken(value: unknown): string {
  if (typeof value !== "string" || !value || value.length > 100) throw new Error("Invalid round.");
  return value;
}

export function parseGoalWindowViewInput(input: unknown): GoalWindowView {
  const value = parseGoalRecord(input);
  if (typeof value.focused !== "boolean") throw new Error("Invalid view.");
  return {
    chatId: value.chatId === null ? null : parseGoalChatId(value.chatId),
    focused: value.focused,
  };
}
