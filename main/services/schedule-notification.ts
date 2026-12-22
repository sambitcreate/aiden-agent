import {
  formatNotificationPayload,
  type NotificationEventCategory,
} from "./notification-preview.js";
import type { ScheduledTask } from "./types.js";

interface ScheduledNotification {
  on(event: "click", listener: () => void): unknown;
  show(): void;
}

export interface ScheduledNotificationDependencies {
  isSupported(): boolean;
  create(options: { title: string; body: string }): ScheduledNotification;
  openChat(chatId: string): void | Promise<void>;
  /** Whether message previews are enabled (defaults to true). */
  previewsEnabled?: boolean;
  /** Event category used for the fixed phrase when previews are disabled. */
  category?: NotificationEventCategory;
  onError?(stage: "delivery" | "navigation", error: unknown): void;
}

export function showScheduledNotification(
  task: ScheduledTask,
  body: string,
  chatId: string | undefined,
  dependencies: ScheduledNotificationDependencies,
): boolean {
  const report = (stage: "delivery" | "navigation", error: unknown) => {
    try {
      dependencies.onError?.(stage, error);
    } catch {
      // Diagnostics are best-effort too; they must not change a saved run.
    }
  };
  if (!task.notify) return false;
  try {
    if (!dependencies.isSupported()) return false;
    const payload = formatNotificationPayload({
      title: task.name,
      body,
      category: dependencies.category ?? "scheduled_task",
      previewsEnabled: dependencies.previewsEnabled !== false,
      titleFallback: "Scheduled task",
    });
    const notification = dependencies.create(payload);
    if (chatId) {
      notification.on("click", () => {
        // Capture both synchronous throws and asynchronous navigation failures.
        void Promise.resolve()
          .then(() => dependencies.openChat(chatId))
          .catch((error: unknown) => report("navigation", error));
      });
    }
    notification.show();
    return true;
  } catch (error) {
    report("delivery", error);
    return false;
  }
}
