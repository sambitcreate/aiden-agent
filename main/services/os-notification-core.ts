// Electron-free OS notification gateway core.
//
// `os-notification-main.ts` binds this factory to Electron's `Notification`
// and `configStore.getSettings()`.

import {
  formatNotificationPayload,
  type FormattedNotificationPayload,
  type NotificationEventCategory,
} from "./notification-preview.js";

export interface OsNotificationInstance {
  on(event: "click", listener: () => void): unknown;
  show(): void;
}

export interface OsNotificationRequest {
  readonly title: string;
  readonly body: string;
  readonly category: NotificationEventCategory;
  readonly titleFallback?: string;
  readonly maxTitleChars?: number;
  readonly maxBodyChars?: number;
  /** Checked before and after reading settings so focus suppression never races. */
  readonly isSuppressed?: () => boolean;
  readonly onClick?: () => void | Promise<void>;
  /** Diagnostic hook; callers must not log notification bodies. */
  readonly onError?: (stage: "delivery" | "navigation", error: unknown) => void;
}

export interface OsNotificationGatewayDeps {
  readonly isSupported: () => boolean;
  readonly create: (payload: FormattedNotificationPayload) => OsNotificationInstance;
  readonly previewsEnabled: () => Promise<boolean> | boolean;
}

export interface OsNotificationGateway {
  arePreviewsEnabled(): Promise<boolean>;
  showFormatted(
    payload: FormattedNotificationPayload,
    options?: {
      readonly onClick?: () => void | Promise<void>;
      readonly onError?: (stage: "delivery" | "navigation", error: unknown) => void;
    },
  ): boolean;
  post(request: OsNotificationRequest): Promise<boolean>;
}

export function createOsNotificationGateway(
  deps: OsNotificationGatewayDeps,
): OsNotificationGateway {
  const report = (
    onError: OsNotificationRequest["onError"],
    stage: "delivery" | "navigation",
    error: unknown,
  ) => {
    try {
      onError?.(stage, error);
    } catch {
      // Diagnostics are best-effort and must never interrupt callers.
    }
  };

  const arePreviewsEnabled = async (): Promise<boolean> => {
    try {
      return (await deps.previewsEnabled()) !== false;
    } catch {
      // Fail closed on settings read errors so private content is never leaked.
      return false;
    }
  };

  const showFormatted: OsNotificationGateway["showFormatted"] = (payload, options = {}) => {
    try {
      if (!deps.isSupported()) return false;
      const notification = deps.create(payload);
      if (options.onClick) {
        const handleClick = options.onClick;
        notification.on("click", () => {
          void Promise.resolve()
            .then(() => handleClick())
            .catch((error: unknown) => report(options.onError, "navigation", error));
        });
      }
      notification.show();
      return true;
    } catch (error) {
      report(options.onError, "delivery", error);
      return false;
    }
  };

  return {
    arePreviewsEnabled,
    showFormatted,
    async post(request) {
      try {
        if (request.isSuppressed?.()) return false;
        const previewsEnabled = await arePreviewsEnabled();
        if (request.isSuppressed?.()) return false;
        const payload = formatNotificationPayload({
          title: request.title,
          body: request.body,
          category: request.category,
          previewsEnabled,
          ...(request.titleFallback !== undefined ? { titleFallback: request.titleFallback } : {}),
          ...(request.maxTitleChars !== undefined ? { maxTitleChars: request.maxTitleChars } : {}),
          ...(request.maxBodyChars !== undefined ? { maxBodyChars: request.maxBodyChars } : {}),
        });
        return showFormatted(payload, {
          ...(request.onClick ? { onClick: request.onClick } : {}),
          ...(request.onError ? { onError: request.onError } : {}),
        });
      } catch (error) {
        report(request.onError, "delivery", error);
        return false;
      }
    },
  };
}
