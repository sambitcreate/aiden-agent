// Transcript hover action that forks the chat at one message. Settled replies
// offer "Fork from here"; sent prompts offer "Edit in fork". Right-clicking a
// settled message, or Shift+F10 on one of its actions, offers the same fork,
// "Fork with summary…", and Copy for a text selection inside it.

import * as React from "react";
import { Copy, GitFork, ListCollapse, SquarePen } from "lucide-react";
import { cn } from "../lib/ui-utils";
import { openContextMenuFromKeyboard } from "../lib/keyboard-context-menu";
import type { ChatForkPosition } from "../shared/chat-copy-contract";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "./ui";

export interface MessageForkAction {
  onFork: () => void;
  /** Fork and summarize what followed; absent when nothing follows this message. */
  onForkWithSummary?: () => void;
}

/**
 * When set, forking is unavailable right now and this explains why. A context
 * rather than a field on each row's action, so a turn starting or ending
 * updates the fork controls alone instead of re-rendering every memoized
 * transcript row.
 */
export const ForkDisabledReasonContext = React.createContext<string | null>(null);

interface ForkMessageButtonProps {
  action: MessageForkAction;
  kind: "fork" | "edit";
  className?: string;
}

function forkLabel(kind: "fork" | "edit"): string {
  return kind === "fork" ? "Fork from here" : "Edit in fork";
}

export function ForkMessageButton({ action, kind, className }: ForkMessageButtonProps) {
  const label = forkLabel(kind);
  const disabledReason = React.useContext(ForkDisabledReasonContext);
  const Icon = kind === "fork" ? GitFork : SquarePen;
  return (
    <button
      type="button"
      onClick={disabledReason ? undefined : action.onFork}
      aria-label={label}
      aria-disabled={disabledReason ? true : undefined}
      title={disabledReason ?? (action.onForkWithSummary ? `${label} (⇧F10 for more)` : label)}
      data-fork-action={kind}
      className={cn(
        "inline-flex items-center gap-1 rounded-pill px-1.5 py-1 text-tertiary outline-none",
        "transition-[background-color,box-shadow,color] duration-(--motion-duration) ease-standard hover:bg-list-hover hover:text-secondary active:bg-list-selection focus-visible:bg-list-selection",
        "aria-disabled:cursor-default aria-disabled:hover:bg-transparent aria-disabled:hover:text-tertiary aria-disabled:[&>svg]:opacity-45",
        className,
      )}
    >
      <Icon aria-hidden="true" className="size-3.5" />
    </button>
  );
}

/** The selected text when the selection lies inside `container`. */
function selectedTextWithin(container: Element): string {
  if (typeof window === "undefined" || typeof window.getSelection !== "function") return "";
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return "";
  const range = selection.getRangeAt(0);
  return container.contains(range.commonAncestorContainer) ? selection.toString() : "";
}

function ForkMenuContent({
  selectedText,
  kind,
  disabled,
  onFork,
  onForkWithSummary,
}: {
  selectedText: string;
  kind: "fork" | "edit";
  disabled: boolean;
  onFork: () => void;
  onForkWithSummary?: () => void;
}) {
  return (
    <ContextMenuContent>
      {selectedText ? (
        <>
          <ContextMenuItem onSelect={() => void navigator.clipboard?.writeText(selectedText)}>
            <Copy aria-hidden="true" className="size-4 text-tertiary" />
            Copy
          </ContextMenuItem>
          <ContextMenuSeparator />
        </>
      ) : null}
      <ContextMenuItem disabled={disabled} onSelect={onFork}>
        {kind === "fork" ? (
          <GitFork aria-hidden="true" className="size-4 text-tertiary" />
        ) : (
          <SquarePen aria-hidden="true" className="size-4 text-tertiary" />
        )}
        {forkLabel(kind)}
      </ContextMenuItem>
      {onForkWithSummary ? (
        <ContextMenuItem disabled={disabled} onSelect={onForkWithSummary}>
          <ListCollapse aria-hidden="true" className="size-4 text-tertiary" />
          {kind === "fork" ? "Fork with summary…" : "Edit in fork with summary…"}
        </ContextMenuItem>
      ) : null}
    </ContextMenuContent>
  );
}

interface MessageForkContextMenuProps {
  /** Absent while the message cannot fork yet; the wrapper stays so the row keeps its elements. */
  action?: MessageForkAction;
  kind: "fork" | "edit";
  children: React.ReactElement;
}

/** Wraps one settled message so a right-click offers its fork actions. */
export function MessageForkContextMenu({ action, kind, children }: MessageForkContextMenuProps) {
  const [selectedText, setSelectedText] = React.useState("");
  const disabled = Boolean(React.useContext(ForkDisabledReasonContext));
  if (!action) {
    return (
      <ContextMenu>
        <ContextMenuTrigger asChild disabled>
          {children}
        </ContextMenuTrigger>
        {null}
      </ContextMenu>
    );
  }
  return (
    <ContextMenu>
      <ContextMenuTrigger
        asChild
        onContextMenu={(event) => setSelectedText(selectedTextWithin(event.currentTarget))}
        onKeyDown={openContextMenuFromKeyboard}
      >
        {children}
      </ContextMenuTrigger>
      <ForkMenuContent
        selectedText={selectedText}
        kind={kind}
        disabled={disabled}
        onFork={action.onFork}
        onForkWithSummary={action.onForkWithSummary}
      />
    </ContextMenu>
  );
}

export interface DelegatedForkTarget {
  messageId: string;
  kind: "fork" | "edit";
  hasSummary: boolean;
  selectedText: string;
}

export interface DelegatedForkMenuHandle {
  openFromEvent: (event: React.MouseEvent<HTMLElement>) => void;
}

function findForkRowTarget(
  target: EventTarget | null,
  root: Element | null,
): DelegatedForkTarget | null {
  const element =
    target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
  const row = element?.closest<HTMLElement>("[data-fork-message-id]") ?? null;
  if (!row || (root && !root.contains(row))) return null;
  const messageId = row.dataset.forkMessageId;
  if (!messageId) return null;
  const kind = row.dataset.forkKind === "edit" ? "edit" : "fork";
  const hasSummary = row.dataset.forkHasSummary === "true";
  return {
    messageId,
    kind,
    hasSummary,
    selectedText: selectedTextWithin(row),
  };
}

/**
 * Single transcript-level context menu delegated across all forkable message
 * rows via `data-fork-message-id` / `data-fork-kind` attributes.
 */
export function DelegatedForkContextMenu({
  enabled,
  transcriptRef,
  handlerRef,
  onFork,
  onForkWithSummary,
}: {
  enabled: boolean;
  transcriptRef: React.RefObject<HTMLDivElement | null>;
  handlerRef: React.RefObject<DelegatedForkMenuHandle | null>;
  onFork: (messageId: string, position: ChatForkPosition) => void;
  onForkWithSummary?: (messageId: string, position: ChatForkPosition) => void;
}) {
  const [target, setTarget] = React.useState<DelegatedForkTarget | null>(null);
  const triggerRef = React.useRef<HTMLSpanElement | null>(null);
  const disabled = Boolean(React.useContext(ForkDisabledReasonContext));

  React.useImperativeHandle(
    handlerRef,
    () => ({
      openFromEvent: (event) => {
        if (!enabled) return;
        const resolved = findForkRowTarget(event.target, transcriptRef.current);
        if (!resolved || !triggerRef.current) return;
        event.preventDefault();
        setTarget(resolved);
        triggerRef.current.dispatchEvent(
          new MouseEvent("contextmenu", {
            bubbles: true,
            cancelable: true,
            clientX: event.clientX,
            clientY: event.clientY,
          }),
        );
      },
    }),
    [enabled, transcriptRef],
  );

  if (!enabled) return null;

  const position: ChatForkPosition = target?.kind === "edit" ? "before" : "after";
  return (
    <ContextMenu
      onOpenChange={(open) => {
        if (!open) setTarget(null);
      }}
    >
      <ContextMenuTrigger asChild>
        <span
          ref={triggerRef}
          aria-hidden="true"
          className="pointer-events-none fixed size-0 overflow-hidden"
        />
      </ContextMenuTrigger>
      {target ? (
        <ForkMenuContent
          selectedText={target.selectedText}
          kind={target.kind}
          disabled={disabled}
          onFork={() => onFork(target.messageId, position)}
          onForkWithSummary={
            target.hasSummary && onForkWithSummary
              ? () => onForkWithSummary(target.messageId, position)
              : undefined
          }
        />
      ) : null}
    </ContextMenu>
  );
}
