import { type BotPendingAccessRequest } from "../../../renderer/shared/bot-access-requests.js";
import type { BotAccessRequests } from "./bot-access-requests.js";
// The Mac notification for a hand-off card (plan §4.1, blueprint G24):
// "Ada needs you to: Enter the 2FA code for your bank". It is posted when a
// card opens while no Aiden window is focused, once per `waitId`, and clicking
// it opens that Bot's chat. There is no setting of its own: macOS
// notification permission decides whether it shows.
//
// Pure: the Electron `Notification`, window focus and navigation come in as
// dependencies (`bot-session-main.ts` wires them).

import type { BotPendingHandoff } from "../../../renderer/shared/bot-handoffs.js";
import { formatNotificationPayload } from "../notification-preview.js";
import type { BotHandoffs } from "./bot-handoffs.js";

/** Wait ids already announced; old ones fall off so a long session stays bounded. */
const REMEMBERED_WAIT_IDS = 256;

export interface BotHandoffNotificationOptions {
  title: string;
  body: string;
  onClick(): void;
}

export interface BotHandoffNotifierDeps {
  /** Whether any Aiden window has focus; the card is in front of the person then. */
  isAppFocused(): boolean;
  /** Show one notification. A throw is reported, never raised. */
  show(notification: BotHandoffNotificationOptions): void;
  /** The Bot's display name, or undefined once it is gone. */
  botName(botId: string): string | undefined | Promise<string | undefined>;
  /** Open the Bot's chat (`/bots/<id>/chat`). */
  onClick(botId: string): void | Promise<void>;
  /** Whether notification message previews are enabled (defaults to true). */
  previewsEnabled?(): boolean | Promise<boolean>;
  /** Whether the card still waits; checked again after the name is read. */
  isPending?(botId: string, waitId: string): boolean;
  onError?(stage: "delivery" | "navigation", error: unknown): void;
}

export interface BotHandoffNotifier {
  /** A card opened. Resolves true when a notification was shown for it. */
  opened(prompt: BotPendingHandoff | BotPendingAccessRequest): Promise<boolean>;
}

/** "Ada needs you to: <action>" when previews are on, or "Needs your input" when off. */
export function botHandoffNotificationBody(
  botName: string,
  action: string,
  previewsEnabled = true,
): string {
  return formatNotificationPayload({
    title: botName,
    body: `${botName} needs you to: ${action}`,
    category: "needs_input",
    previewsEnabled,
    titleFallback: "Your Bot",
  }).body;
}

export function createBotHandoffNotifier(deps: BotHandoffNotifierDeps): BotHandoffNotifier {
  const announced = new Set<string>();
  const report = (stage: "delivery" | "navigation", error: unknown) => {
    try {
      deps.onError?.(stage, error);
    } catch {
      // Diagnostics are best-effort; they never change the card.
    }
  };
  const remember = (waitId: string) => {
    announced.add(waitId);
    if (announced.size > REMEMBERED_WAIT_IDS) announced.delete(announced.values().next().value!);
  };

  return {
    async opened(prompt) {
      if (announced.has(prompt.waitId)) return false;
      // Claimed before any await, so two change events for one card post one notification.
      remember(prompt.waitId);
      try {
        if (deps.isAppFocused()) return false;
        const name = (await deps.botName(prompt.botId))?.trim();
        if (!name) return false;
        const previewsEnabled = deps.previewsEnabled
          ? (await deps.previewsEnabled()) !== false
          : true;
        if (deps.isPending && !deps.isPending(prompt.botId, prompt.waitId)) return false;
        if (deps.isAppFocused()) return false;
        const action = "choices" in prompt ? `use ${prompt.label}` : prompt.action;
        const payload = formatNotificationPayload({
          title: name,
          body: `${name} needs you to: ${action}`,
          category: "needs_input",
          previewsEnabled,
          titleFallback: "Your Bot",
        });
        deps.show({
          title: payload.title,
          body: payload.body,
          onClick: () => {
            // Capture both synchronous throws and asynchronous navigation failures.
            void Promise.resolve()
              .then(() => deps.onClick(prompt.botId))
              .catch((error: unknown) => report("navigation", error));
          },
        });
        return true;
      } catch (error) {
        report("delivery", error);
        return false;
      }
    },
  };
}

/**
 * Offer every card `handoffs` opens to `notifier`: on each change, each of
 * that Bot's waiting cards, so a card that opens right after another settles
 * is announced too, and the notifier keeps it to once per `waitId`. Returns a
 * function that stops watching.
 */
export function watchBotHandoffs(
  handoffs: Pick<BotHandoffs, "onChange" | "pending">,
  notifier: BotHandoffNotifier,
): () => void {
  return handoffs.onChange((botId) => {
    for (const prompt of handoffs.pending(botId)) void notifier.opened(prompt);
  });
}

/** Access cards share delivery, focus rechecks and attempt-id deduplication. */
export function watchBotAccessRequests(
  requests: Pick<BotAccessRequests, "onChange" | "pending">,
  notifier: BotHandoffNotifier,
): () => void {
  return requests.onChange((botId) => {
    for (const request of requests.pending(botId)) void notifier.opened(request);
  });
}
