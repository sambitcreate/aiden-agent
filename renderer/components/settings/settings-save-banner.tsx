import * as React from "react";
import { AlertCircle, X } from "lucide-react";
import { Button, Callout, Text } from "../ui";
import { cn } from "../../lib/ui-utils";
import type { SettingsSaveBannerController } from "../../lib/use-settings-save";

export interface SettingsSaveBannerProps {
  /** Optional `useSettingsSave()` or `useSettingsSaveQueue()` controller — supplies error, retry, dismiss, and saving state. */
  save?: SettingsSaveBannerController;
  /** Error message to display. Renders nothing when null or empty. */
  error?: string | null;
  /** Heading above the error detail (defaults to "Changes could not be saved"). */
  title?: string;
  /** Replays the failed patch when provided. */
  onRetry?: () => unknown;
  /** Dismisses the banner when provided. */
  onDismiss?: () => void;
  /** Disables the Retry button while a retry is in flight. */
  retrying?: boolean;
  /** Optional custom accessible label for the Dismiss button. */
  dismissLabel?: string;
  /** Optional contextual recovery action rendered below the error detail. */
  action?: React.ReactNode;
  className?: string;
}

/**
 * Shared accessible inline error banner for Settings persistence failures.
 * Uses the soft-red `Callout` primitive with `role="alert"`, Retry, and Dismiss
 * actions without decorative borders or duplicate toast reporting, and stays
 * pinned at the top of its scroll container so failures below the fold remain visible.
 */
export function SettingsSaveBanner({
  save,
  error,
  title,
  onRetry,
  onDismiss,
  retrying,
  dismissLabel = "Dismiss",
  action,
  className,
}: SettingsSaveBannerProps): React.ReactElement | null {
  const resolvedError = error ?? save?.error;
  const resolvedTitle = title ?? save?.errorTitle ?? "Changes could not be saved";

  const resolvedRetry = onRetry ?? (save?.canRetry ? save.retry : undefined);
  const resolvedDismiss = onDismiss ?? save?.dismiss;
  const resolvedRetrying = retrying ?? save?.saving ?? false;

  if (!resolvedError) return null;

  return (
    <div
      data-settings-save-banner=""
      className={cn("sticky top-0 z-20 -mt-2 mb-7 bg-background pt-2 pb-2", className)}
    >
      <Callout color="red" role="alert">
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 items-start gap-2.5">
            <AlertCircle className="mt-0.5 size-4 shrink-0 text-status-red" aria-hidden="true" />
            <div className="min-w-0 flex flex-col gap-0.5">
              <Text variant="small-strong" color="status-red">
                {resolvedTitle}
              </Text>
              <Text as="p" variant="small" color="status-red">
                {resolvedError}
              </Text>
              {action ? (
                <div className="mt-2 flex flex-wrap items-center gap-2">{action}</div>
              ) : null}
            </div>
          </div>
          {resolvedRetry || resolvedDismiss ? (
            <div className="flex shrink-0 items-center gap-1.5">
              {resolvedRetry ? (
                <Button
                  size="small"
                  variant="filled"
                  disabled={resolvedRetrying}
                  onClick={() => void resolvedRetry()}
                >
                  Retry
                </Button>
              ) : null}
              {resolvedDismiss ? (
                <Button
                  size="small"
                  variant="transparent"
                  iconOnly
                  aria-label={dismissLabel}
                  onClick={resolvedDismiss}
                >
                  <X className="size-3.5" aria-hidden="true" />
                </Button>
              ) : null}
            </div>
          ) : null}
        </div>
      </Callout>
    </div>
  );
}
