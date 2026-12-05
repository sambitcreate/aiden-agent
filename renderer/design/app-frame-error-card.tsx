// The card a live app frame shows over its last picture when its page threw,
// didn't load, or its app's server stopped (design mode v2 Phase 4b, S158,
// S160, S179). The live page stays mounted underneath, so a fix's update
// still reaches it and clears the card by itself.
//
// Everything in it is plain text: a page's message has already been through
// `pageText` and React escapes it; load and server sentences are Aiden's own.
// The status fill is the soft danger surface with no border.

import * as React from "react";
import { Button } from "../components/ui";
import { cn } from "../lib/ui-utils";
import type { DesignAppFrameError } from "../shared/design-canvas/app-frame-errors";

/** A message longer than this many characters is clamped to six lines with Show all. */
const CLAMP_CHARS = 240;

const HEADINGS: Record<DesignAppFrameError["origin"], string> = {
  page: "Error in this page",
  load: "The page didn't load",
  server: "The app's dev server stopped",
};

export type ErrorCardSource =
  | { state: "pending" }
  | { state: "found"; text: string }
  | { state: "missing" };
export type ErrorCardLogs =
  | { state: "loading" }
  | { state: "lines"; lines: readonly string[] }
  | { state: "unseen" };

export type AppFrameErrorCardProps = {
  error: DesignAppFrameError;
  /** Page errors: main's name for the source, or that it found none. */
  source?: ErrorCardSource;
  /** Server errors: the last output lines, or that Aiden can't see them (an attached server). */
  logs?: ErrorCardLogs;
  onFix(): void;
  onCopy(): void;
  /** Page and load errors: hide the card so the live page shows. */
  onShowPage?(): void;
  /** Load errors: load the route again. */
  onReload?(): void;
  /** Server errors: today's retry. */
  onRetry?(): void;
};

const stop = (event: React.SyntheticEvent) => event.stopPropagation();

function CardButton({
  children,
  onClick,
  variant = "muted",
}: {
  children: React.ReactNode;
  onClick(): void;
  variant?: "muted" | "filled";
}) {
  return (
    <Button
      variant={variant}
      size="small"
      className="nodrag nopan"
      onPointerDown={stop}
      onDoubleClick={stop}
      onClick={onClick}
    >
      {children}
    </Button>
  );
}

export function AppFrameErrorCard({
  error,
  source,
  logs,
  onFix,
  onCopy,
  onShowPage,
  onReload,
  onRetry,
}: AppFrameErrorCardProps) {
  const headingId = React.useId();
  // Show all belongs to one message: another error in its place starts clamped.
  const [all, setAll] = React.useState<string | null>(null);
  const expanded = all === error.message;
  const long = error.message.length > CLAMP_CHARS;
  const more = error.origin === "page" ? error.more : 0;
  return (
    <div
      role="group"
      aria-labelledby={headingId}
      data-app-frame-error={error.origin}
      className="nodrag nopan flex max-h-full w-full max-w-md flex-col gap-2 overflow-auto rounded-button bg-status-red-surface p-3 text-left"
      onPointerDown={stop}
      onDoubleClick={stop}
    >
      <span id={headingId} className="text-strong text-primary">
        {HEADINGS[error.origin]}
      </span>
      <span
        data-clamped={long && !expanded ? "" : undefined}
        className={cn(
          "whitespace-pre-wrap break-words text-small text-primary",
          long && !expanded && "line-clamp-6",
        )}
      >
        {error.message}
      </span>
      {long ? (
        <Button
          variant="transparent"
          size="small"
          aria-expanded={expanded}
          className="nodrag nopan -ml-3 self-start text-secondary"
          onPointerDown={stop}
          onDoubleClick={stop}
          onClick={() => setAll(expanded ? null : error.message)}
        >
          {expanded ? "Show less" : "Show all"}
        </Button>
      ) : null}
      {more > 0 ? <span className="text-small text-secondary">{`+${more} more`}</span> : null}
      {error.origin === "page" && source?.state === "found" ? (
        <span className="break-all font-mono text-small text-secondary">{source.text}</span>
      ) : null}
      {error.origin === "page" && source?.state === "missing" ? (
        <span className="text-small text-secondary">Source not found in the app's files.</span>
      ) : null}
      {error.origin === "server" && logs?.state === "lines" && logs.lines.length > 0 ? (
        <div
          role="region"
          aria-label="Last output"
          tabIndex={0}
          className="nowheel max-h-40 overflow-auto rounded-button bg-popover/60 p-2 font-mono text-small text-secondary"
        >
          {logs.lines.map((line, index) => (
            <div key={index} className="whitespace-pre break-normal">
              {line}
            </div>
          ))}
        </div>
      ) : null}
      {error.origin === "server" && logs?.state === "unseen" ? (
        <span className="text-small text-secondary">Aiden can't see this server's output.</span>
      ) : null}
      {error.origin === "page" ? (
        <span className="text-small text-secondary">Reported by the page.</span>
      ) : null}
      <div className="flex flex-wrap gap-2 pt-1">
        <CardButton variant="filled" onClick={onFix}>
          Fix with Aiden
        </CardButton>
        <CardButton onClick={onCopy}>Copy</CardButton>
        {onReload && error.origin === "load" ? (
          <CardButton onClick={onReload}>Reload</CardButton>
        ) : null}
        {onShowPage && error.origin !== "server" ? (
          <CardButton onClick={onShowPage}>Show page</CardButton>
        ) : null}
        {onRetry && error.origin === "server" ? (
          <CardButton onClick={onRetry}>Retry</CardButton>
        ) : null}
      </div>
    </div>
  );
}
