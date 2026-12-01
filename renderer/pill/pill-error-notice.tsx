// A failed dictation in the pill: the reason, whether History kept the
// recording, and Retry and Dismiss when the pill still holds that recording.

import { X } from "lucide-react";

export interface PillErrorNoticeProps {
  message: string;
  savedToHistory: boolean;
  /** Retry and Dismiss are offered only for a failure the pill can re-run. */
  retryable: boolean;
  onRetry: () => void;
  onDismiss: () => void;
}

export function PillErrorNotice({ message, savedToHistory, retryable, onRetry, onDismiss }: PillErrorNoticeProps) {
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
          <button
            type="button"
            aria-keyshortcuts="Enter"
            onClick={onRetry}
            className="rounded-control bg-fill-accent px-2.5 py-1 text-mini font-medium text-fill-accent-foreground transition-colors duration-150 ease-out hover:bg-fill-accent-hover active:bg-fill-accent-active"
          >
            Retry
          </button>
          <button
            type="button"
            aria-label="Dismiss"
            aria-keyshortcuts="Escape"
            onClick={onDismiss}
            className="flex size-6 items-center justify-center rounded-full text-tertiary transition-colors duration-150 ease-out hover:bg-control hover:text-primary"
          >
            <X className="size-3.5" />
          </button>
        </span>
      ) : null}
    </>
  );
}
