// Central main-process OS notification gateway.
//
// Reads `AppSettings.notificationPreviews` from `configStore`, formats and
// redacts payloads via `notification-preview.ts`, and posts the Electron
// `Notification`. Background subagent notifications (`subagent-notifications.ts`)
// intentionally stay separate and remain strictly redacted regardless of this
// setting.

import { Notification } from "../platform.js";
import { configStore } from "./config-store.js";
import type { FormattedNotificationPayload } from "./notification-preview.js";
import { createOsNotificationGateway, type OsNotificationRequest } from "./os-notification-core.js";

export {
  createOsNotificationGateway,
  type OsNotificationGateway,
  type OsNotificationGatewayDeps,
  type OsNotificationInstance,
  type OsNotificationRequest,
} from "./os-notification-core.js";

/** Read `AppSettings.notificationPreviews` from `configStore`, defaulting to `true` and failing closed on read errors. */
export async function areNotificationPreviewsEnabled(): Promise<boolean> {
  if (typeof configStore?.getSettings !== "function") return true;
  try {
    const settings = await configStore.getSettings();
    return settings.notificationPreviews !== false;
  } catch {
    return false;
  }
}

const defaultGateway = createOsNotificationGateway({
  isSupported: () => Notification.isSupported(),
  create: (payload) => new Notification(payload),
  previewsEnabled: areNotificationPreviewsEnabled,
});

/** Format through the central privacy gateway and post one Electron OS notification. */
export function postOsNotification(request: OsNotificationRequest): Promise<boolean> {
  return defaultGateway.post(request);
}

/** Post a pre-formatted payload through the central Electron notification seam. */
export function showFormattedOsNotification(
  payload: FormattedNotificationPayload,
  options?: {
    readonly onClick?: () => void | Promise<void>;
    readonly onError?: (stage: "delivery" | "navigation", error: unknown) => void;
  },
): boolean {
  return defaultGateway.showFormatted(payload, options);
}
