// A failed dictation in the pill: the reason, whether History kept the
// recording, and Retry and Dismiss when the pill still holds that recording.

import { RotateCcw, X } from "lucide-react";

export interface PillErrorNoticeProps {
  message: string;
  savedToHistory: boolean;
  /** Retry and Dismiss are offered only for a failure the pill can re-run. */
  retryable: boolean;
  onRetry: () => void;
  onDismiss: () => void;
}

export function PillErrorNotice({
  message,
  savedToHistory,
  retryable,
  onRetry,
  onDismiss,
}: PillErrorNoticeProps) {
  return (
    <>
      {/* The pill window is 56px tall: a saved failure keeps one line of reason
          (History has the rest), any other failure two. The title holds it all. */}
      <span className="flex min-w-0 flex-1 flex-col gap-0.5" title={message}>
        <span
          className={`break-words text-mini leading-tight text-support-red ${
            savedToHistory ? "line-clamp-1" : "line-clamp-2"
          }`}
        >
          {message}
        </span>
        {savedToHistory ? (
          <span className="text-mini leading-tight text-tertiary">Saved to History</span>
        ) : null}
      </span>
      {retryable ? (
        <span className="flex shrink-0 items-center gap-1">
          {/* Icon first; "Retry" slides out beside it on hover or keyboard focus,
              inside the pill, since a tooltip would be clipped by its small window. */}
          <button
            type="button"
            aria-label="Retry"
            aria-keyshortcuts="Enter"
            title="Retry"
            onClick={onRetry}
            className="group flex h-6 items-center rounded-pill bg-fill-accent px-[5px] text-mini font-medium text-fill-accent-foreground transition-colors duration-(--motion-duration) ease-standard hover:bg-fill-accent-hover focus-visible:bg-fill-accent-hover active:bg-fill-accent-active"
          >
            <RotateCcw className="size-3.5 shrink-0" aria-hidden="true" />
            <span
              aria-hidden="true"
              className="max-w-0 overflow-hidden whitespace-nowrap opacity-0 transition-[max-width,opacity,padding] duration-(--motion-duration) ease-standard group-hover:max-w-12 group-hover:pl-1 group-hover:pr-0.5 group-hover:opacity-100 group-focus-visible:max-w-12 group-focus-visible:pl-1 group-focus-visible:pr-0.5 group-focus-visible:opacity-100 motion-reduce:transition-none"
            >
              Retry
            </span>
          </button>
          <button
            type="button"
            aria-label="Dismiss"
            aria-keyshortcuts="Escape"
            onClick={onDismiss}
            className="flex size-6 items-center justify-center rounded-pill text-tertiary transition-colors duration-(--motion-duration) ease-standard hover:bg-control hover:text-primary"
          >
            <X className="size-3.5" />
          </button>
        </span>
      ) : null}
    </>
  );
}
