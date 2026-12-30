import * as React from "react";
import {
  BellDot,
  Check,
  CheckCheck,
  CircleAlert,
  GitFork,
  MessageCircleQuestion,
  MessagesSquare,
  ShieldAlert,
  Unplug,
  type LucideIcon,
} from "lucide-react";
import { AidenActivityMark } from "../aiden-activity-mark";
import {
  Button,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
  ContextMenuTrigger,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  focusMovedAway,
  SidebarListItem,
} from "../ui";
import { ChatRowStatus } from "../chat-row-status";
import { RemoteHostMarker } from "../sidebar-remote";
import { Tooltip } from "../ui-primitives";
import { SidebarOverflowMenu } from "./sidebar-overflow-menu";
import { openContextMenuFromKeyboard } from "../../lib/keyboard-context-menu";
import { cn } from "../../lib/ui-utils";
import type { ChatRowState } from "../../shared/chat-row-state";

/** One surface's submenu parts, for a row menu that nests (Snooze). */
export interface ChatRowSubMenu {
  Sub: typeof DropdownMenuSub | typeof ContextMenuSub;
  Trigger: typeof DropdownMenuSubTrigger | typeof ContextMenuSubTrigger;
  Content: typeof DropdownMenuSubContent | typeof ContextMenuSubContent;
}

const DROPDOWN_SUB: ChatRowSubMenu = {
  Sub: DropdownMenuSub,
  Trigger: DropdownMenuSubTrigger,
  Content: DropdownMenuSubContent,
};
const CONTEXT_SUB: ChatRowSubMenu = {
  Sub: ContextMenuSub,
  Trigger: ContextMenuSubTrigger,
  Content: ContextMenuSubContent,
};

/**
 * Builds a row's actions once for both surfaces that show them: the
 * right-click context menu and the ••• dropdown. Each call gets that
 * surface's item, separator and submenu components.
 */
export type ChatRowMenu = (
  Item: typeof DropdownMenuItem | typeof ContextMenuItem,
  Separator: typeof DropdownMenuSeparator | typeof ContextMenuSeparator,
  SubMenu: ChatRowSubMenu,
) => React.ReactNode;

/**
 * How the row lays out its slots: the one-line sidebar row, or the Inbox's
 * compact two-line row (meta and trailing status on line 1, title on line 2),
 * which reuses every other prop unchanged and reads its extra parts from `inbox`.
 */
export type ChatRowLayout = "standard" | "inbox";

export type ChatRowInboxTone = "warning" | "danger" | "working" | "quiet";

export interface ChatRowInboxAction {
  kind: "mark_read" | "acknowledge";
  onSelect: () => void;
}

/** The Inbox row's parts. Used only with `layout="inbox"`. */
export interface ChatRowInbox {
  /** Line 1: `project`, or `project · host` when paired hosts exist. */
  meta: string;
  /**
   * A small mark before `meta`, such as a Bot's face. It sits in line 1 rather
   * than leading the row, so every Inbox title starts at the same edge.
   */
  metaIcon?: React.ReactNode;
  status: {
    /** "Approval", "Working 4m", or an age such as "2h". */
    label: string;
    /** The label in full for the accessible name, when the row shows a short form ("Until Mon 9 AM"). */
    spoken?: string;
    tone: ChatRowInboxTone;
    /** How long a Needs you row has waited. */
    wait?: string;
    /** Which Needs you reason, for the status icon. A Bot's is always `needs_you`. */
    needsYou?: "approval" | "question" | "failed" | "interrupted" | "unavailable" | "needs_you";
  };
  /** The tooltip and `aria-description`: the request, question or failure. */
  description?: string;
  unread?: boolean;
  /** Held in place during a freeze after it left, or its host is offline. */
  dimmed?: boolean;
  /** The one hover icon. Needs you rows other than Failed get none. */
  action?: ChatRowInboxAction;
}

export interface ChatRowStatusProps {
  state: ChatRowState;
  /** Unseen output. Ignored while the row is the open chat. */
  unread: boolean;
  /** The newest output is a failed turn; shown only while unread. */
  failed?: boolean;
}

export interface ChatRowProps {
  /** The plain chat title, used for the accessible names of the row's controls. */
  title: string;
  /** Rich title content, such as an animated title reveal. Defaults to `title`. */
  titleContent?: React.ReactNode;
  status: ChatRowStatusProps;
  /** The open chat. It never shows unread: the person is reading it. */
  selected?: boolean;
  indented?: boolean;
  layout?: ChatRowLayout;
  /** A leading icon, such as a progress spinner. */
  icon?: React.ReactNode;
  /** Extra busy work beyond a Working run (for example a rename in flight). */
  busy?: boolean;
  /** The source chat's label when this chat is a fork. */
  forkedFrom?: string;
  /** "Started by “Release prep”" for a chat another chat started. */
  startedByChat?: string;
  /** The chat lives on a paired host: shows its marker and mutes last-known rows. */
  remote?: { hostLabel: string; stale: boolean };
  /** Context glyphs (workspace, pull requests) shown before the status. */
  context?: React.ReactNode;
  /** The ⌘-number hint, shown only while shortcuts are revealed. */
  shortcutHint?: string;
  /** While the person holds the shortcut modifier: show hints, hide the ••• button. */
  shortcutsRevealed?: boolean;
  ariaKeyShortcuts?: string;
  /** The row's actions. Without it the row has no context menu and no ••• button. */
  menu?: ChatRowMenu;
  /** Fires when the row's context or overflow menu opens. */
  onMenuOpen?: () => void;
  /** The Inbox row's parts, with `layout="inbox"`. */
  inbox?: ChatRowInbox;
  /** Makes a standard row selectable in its list (`use-row-selection.ts`) under this id. */
  selectId?: string;
  /** The row is part of the list's multi-selection. */
  inSelection?: boolean;
  onOpen: () => void;
  onPointerEnter?: () => void;
  onFocus?: () => void;
}

const OVERFLOW_TRIGGER_CLASS =
  "pointer-events-none absolute right-1.5 top-1/2 size-7 -translate-y-1/2 text-tertiary opacity-0 transition-opacity duration-(--motion-duration) ease-standard group-hover/chat-row:pointer-events-auto group-hover/chat-row:opacity-100 group-focus-within/chat-row:pointer-events-auto group-focus-within/chat-row:opacity-100 focus-visible:pointer-events-auto focus-visible:opacity-100 data-[state=open]:pointer-events-auto data-[state=open]:opacity-100 motion-reduce:transition-none";

interface PendingContextMenu {
  clientX: number;
  clientY: number;
  opener: HTMLElement | null;
  nonce: number;
}

/**
 * Mounts Radix `<ContextMenu>` only once a row is actually right-clicked or
 * opened via Shift+F10 / ContextMenu key, keeping idle rows free of per-row
 * Radix providers, portals, and layer subscriptions (matching
 * `DelegatedForkContextMenu` and `SidebarOverflowMenu`).
 */
function LazyChatRowContextMenu({
  request,
  menu,
  onOpenChange,
}: {
  request: PendingContextMenu;
  menu: ChatRowMenu;
  onOpenChange: (open: boolean) => void;
}) {
  const [open, setOpen] = React.useState(false);
  const triggerRef = React.useRef<HTMLSpanElement | null>(null);
  const openerRef = React.useRef<HTMLElement | null>(null);

  React.useLayoutEffect(() => {
    openerRef.current = request.opener;
    const trigger = triggerRef.current;
    if (!trigger) return;
    trigger.dispatchEvent(
      new MouseEvent("contextmenu", {
        bubbles: true,
        cancelable: true,
        clientX: request.clientX,
        clientY: request.clientY,
      }),
    );
  }, [request.clientX, request.clientY, request.nonce, request.opener]);

  const handleOpenChange = React.useCallback(
    (nextOpen: boolean) => {
      setOpen(nextOpen);
      onOpenChange(nextOpen);
    },
    [onOpenChange],
  );

  return (
    <ContextMenu onOpenChange={handleOpenChange}>
      <ContextMenuTrigger asChild>
        <span
          ref={triggerRef}
          aria-hidden="true"
          className="pointer-events-none fixed size-0 overflow-hidden"
        />
      </ContextMenuTrigger>
      <ContextMenuContent
        onCloseAutoFocus={(event) => {
          if (event.defaultPrevented) return;
          if (focusMovedAway(event)) {
            event.preventDefault();
            return;
          }
          const opener = openerRef.current;
          if (opener?.isConnected) {
            event.preventDefault();
            opener.focus();
          }
        }}
      >
        {open ? menu(ContextMenuItem, ContextMenuSeparator, CONTEXT_SUB) : null}
      </ContextMenuContent>
    </ContextMenu>
  );
}

function useRowMenuState(onMenuOpen?: () => void) {
  const [contextMenuOpen, setContextMenuOpen] = React.useState(false);
  const [overflowMenuOpen, setOverflowMenuOpen] = React.useState(false);
  const [contextMenuRequest, setContextMenuRequest] = React.useState<PendingContextMenu | null>(
    null,
  );
  const contextMenuNonceRef = React.useRef(0);
  const onMenuOpenRef = React.useRef(onMenuOpen);
  onMenuOpenRef.current = onMenuOpen;

  const handleContextMenu = React.useCallback((event: React.MouseEvent<HTMLElement>) => {
    event.preventDefault();
    contextMenuNonceRef.current += 1;
    setContextMenuRequest({
      clientX: event.clientX,
      clientY: event.clientY,
      opener: event.currentTarget,
      nonce: contextMenuNonceRef.current,
    });
  }, []);

  const handleContextMenuOpenChange = React.useCallback((open: boolean) => {
    setContextMenuOpen(open);
    if (open) onMenuOpenRef.current?.();
  }, []);

  const handleOverflowMenuOpenChange = React.useCallback((open: boolean) => {
    setOverflowMenuOpen(open);
    if (open) onMenuOpenRef.current?.();
  }, []);

  return {
    contextMenuOpen,
    overflowMenuOpen,
    contextMenuRequest,
    handleContextMenu,
    handleContextMenuOpenChange,
    handleOverflowMenuOpenChange,
  };
}

function sameStatus(a: ChatRowStatusProps, b: ChatRowStatusProps): boolean {
  return (
    a === b ||
    (a.state === b.state && a.unread === b.unread && (a.failed === true) === (b.failed === true))
  );
}

function sameRemote(a: ChatRowProps["remote"], b: ChatRowProps["remote"]): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.hostLabel === b.hostLabel && a.stale === b.stale;
}

function sameInbox(a: ChatRowProps["inbox"], b: ChatRowProps["inbox"]): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.meta === b.meta &&
    Object.is(a.metaIcon, b.metaIcon) &&
    a.description === b.description &&
    a.unread === b.unread &&
    a.dimmed === b.dimmed &&
    a.status.label === b.status.label &&
    a.status.spoken === b.status.spoken &&
    a.status.tone === b.status.tone &&
    a.status.wait === b.status.wait &&
    a.status.needsYou === b.status.needsYou &&
    (a.action === b.action ||
      (Boolean(a.action && b.action) &&
        a.action!.kind === b.action!.kind &&
        a.action!.onSelect === b.action!.onSelect))
  );
}

function areChatRowPropsEqual(prev: ChatRowProps, next: ChatRowProps): boolean {
  return (
    prev.title === next.title &&
    Object.is(prev.titleContent, next.titleContent) &&
    sameStatus(prev.status, next.status) &&
    Boolean(prev.selected) === Boolean(next.selected) &&
    Boolean(prev.indented) === Boolean(next.indented) &&
    (prev.layout ?? "standard") === (next.layout ?? "standard") &&
    Object.is(prev.icon, next.icon) &&
    Boolean(prev.busy) === Boolean(next.busy) &&
    prev.forkedFrom === next.forkedFrom &&
    prev.startedByChat === next.startedByChat &&
    sameRemote(prev.remote, next.remote) &&
    Object.is(prev.context, next.context) &&
    prev.shortcutHint === next.shortcutHint &&
    Boolean(prev.shortcutsRevealed) === Boolean(next.shortcutsRevealed) &&
    prev.ariaKeyShortcuts === next.ariaKeyShortcuts &&
    prev.menu === next.menu &&
    prev.onMenuOpen === next.onMenuOpen &&
    sameInbox(prev.inbox, next.inbox) &&
    prev.selectId === next.selectId &&
    Boolean(prev.inSelection) === Boolean(next.inSelection) &&
    prev.onOpen === next.onOpen &&
    prev.onPointerEnter === next.onPointerEnter &&
    prev.onFocus === next.onFocus
  );
}

/**
 * One chat in a sidebar list, local or on a paired host: title, status pill,
 * context glyphs, shortcut hint and the row's actions.
 */
function ChatRowInner({
  title,
  titleContent = title,
  status,
  selected = false,
  indented = false,
  layout = "standard",
  icon,
  busy = false,
  forkedFrom,
  startedByChat,
  remote,
  context,
  shortcutHint,
  shortcutsRevealed = false,
  ariaKeyShortcuts,
  menu,
  onMenuOpen,
  inbox,
  selectId,
  inSelection = false,
  onOpen,
  onPointerEnter,
  onFocus,
}: ChatRowProps) {
  const {
    contextMenuOpen,
    overflowMenuOpen,
    contextMenuRequest,
    handleContextMenu,
    handleContextMenuOpenChange,
    handleOverflowMenuOpenChange,
  } = useRowMenuState(onMenuOpen);

  if (layout === "inbox" && inbox) {
    return (
      <InboxChatRow
        title={title}
        titleContent={titleContent}
        inbox={inbox}
        icon={icon}
        selected={selected}
        busy={busy || status.state === "working"}
        shortcutHint={shortcutHint}
        shortcutsRevealed={shortcutsRevealed}
        ariaKeyShortcuts={ariaKeyShortcuts}
        menu={menu}
        overflowMenuOpen={overflowMenuOpen}
        contextMenuRequest={contextMenuRequest}
        onContextMenu={handleContextMenu}
        onContextMenuOpenChange={handleContextMenuOpenChange}
        onOverflowMenuOpenChange={handleOverflowMenuOpenChange}
        onOpen={onOpen}
        onPointerEnter={onPointerEnter}
        onFocus={onFocus}
      />
    );
  }
  const overflowShown = Boolean(menu) && !shortcutsRevealed;
  const displayedTitle = remote?.stale ? (
    <span className="text-secondary">{titleContent}</span>
  ) : (
    titleContent
  );
  const item = (
    <SidebarListItem
      data-roving-item
      data-select-id={selectId}
      data-in-selection={inSelection ? "true" : undefined}
      data-chat-row-layout={layout}
      data-remote-chat={remote ? (remote.stale ? "stale" : "live") : undefined}
      className={cn(
        indented && "pl-8",
        inSelection && "bg-list-selection hover:bg-list-selection focus-visible:bg-list-selection",
        // Room for the ••• button while it shows, including while its menu is open.
        overflowShown &&
          "group-hover/chat-row:pr-10 group-focus-within/chat-row:pr-10 group-data-[menu-open=true]/chat-row:pr-10",
      )}
      icon={icon}
      aria-busy={busy || status.state === "working"}
      aria-description={
        [startedByChat, forkedFrom, inSelection ? "Selected" : undefined]
          .filter(Boolean)
          .join(". ") || undefined
      }
      data-forked={forkedFrom ? "true" : undefined}
      data-started-by-chat={startedByChat ? "true" : undefined}
      title={
        startedByChat ? (
          <span className="flex min-w-0 items-center gap-1.5" title={startedByChat}>
            <MessagesSquare aria-hidden="true" className="size-3.5 shrink-0 text-tertiary" />
            <span className="min-w-0 truncate">{displayedTitle}</span>
          </span>
        ) : forkedFrom ? (
          <span className="flex min-w-0 items-center gap-1.5" title={forkedFrom}>
            <GitFork aria-hidden="true" className="size-3.5 shrink-0 text-tertiary" />
            <span className="min-w-0 truncate">{displayedTitle}</span>
          </span>
        ) : (
          displayedTitle
        )
      }
      trailing={
        <span
          className={cn(
            "flex items-center gap-1 transition-opacity duration-(--motion-duration) ease-standard motion-reduce:transition-none",
            // The ••• button takes this spot while the row is hovered or focused.
            overflowShown &&
              "group-hover/chat-row:opacity-0 group-focus-within/chat-row:opacity-0 group-data-[menu-open=true]/chat-row:opacity-0",
          )}
        >
          {shortcutsRevealed && shortcutHint ? (
            <kbd
              aria-hidden="true"
              data-chat-shortcut-hint="true"
              className="inline-flex min-h-5 min-w-8 items-center justify-center rounded-pill bg-control px-1.5 font-sans text-mini font-medium tabular-nums text-tertiary"
            >
              {shortcutHint}
            </kbd>
          ) : null}
          {context}
          {remote ? <RemoteHostMarker hostLabel={remote.hostLabel} stale={remote.stale} /> : null}
          <ChatRowStatus
            state={status.state}
            unread={status.unread && !selected}
            failed={status.failed === true}
          />
        </span>
      }
      aria-keyshortcuts={ariaKeyShortcuts}
      selected={selected}
      onPointerEnter={onPointerEnter}
      onFocus={onFocus}
      onContextMenu={menu ? handleContextMenu : undefined}
      onKeyDown={menu ? openContextMenuFromKeyboard : undefined}
      onClick={onOpen}
    />
  );

  const contained = !selected && !inSelection && !overflowMenuOpen && !contextMenuOpen;

  return (
    <div
      data-roving-row
      data-menu-open={overflowMenuOpen ? "true" : undefined}
      className={cn("group/chat-row relative", contained && "sidebar-chat-row-contained")}
    >
      {item}
      {menu && contextMenuRequest ? (
        <LazyChatRowContextMenu
          request={contextMenuRequest}
          menu={menu}
          onOpenChange={handleContextMenuOpenChange}
        />
      ) : null}
      {menu && overflowShown ? (
        <SidebarOverflowMenu
          ariaLabel={`More for ${title}`}
          triggerClassName={OVERFLOW_TRIGGER_CLASS}
          contentClassName="w-56"
          onOpenChange={handleOverflowMenuOpenChange}
        >
          {() => menu(DropdownMenuItem, DropdownMenuSeparator, DROPDOWN_SUB)}
        </SidebarOverflowMenu>
      ) : null}
    </div>
  );
}

export const ChatRow = React.memo(ChatRowInner, areChatRowPropsEqual);

/**
 * The Inbox row action's label and icon, for the hover icon (`icon`) and the
 * row's menus (`label`, `menuIcon`) alike, so the two always name and draw the
 * same action.
 */
export const CHAT_ROW_INBOX_ACTIONS: Readonly<
  Record<ChatRowInboxAction["kind"], { label: string; icon: LucideIcon; menuIcon: string }>
> = {
  mark_read: { label: "Mark read", icon: CheckCheck, menuIcon: "check-check" },
  acknowledge: { label: "Acknowledge", icon: Check, menuIcon: "check" },
};

function InboxStatusIcon({ status }: { status: ChatRowInbox["status"] }) {
  const className = "size-3 shrink-0";
  if (status.tone === "working") {
    // Only the mark dims; the text keeps its contrast.
    return <AidenActivityMark mark="quad-shuffle" size={12} className="shrink-0 opacity-75" />;
  }
  switch (status.needsYou) {
    case "approval":
      return <ShieldAlert aria-hidden="true" className={className} />;
    case "question":
      return <MessageCircleQuestion aria-hidden="true" className={className} />;
    case "failed":
      return <CircleAlert aria-hidden="true" className={className} />;
    case "interrupted":
    case "unavailable":
      return <Unplug aria-hidden="true" className={className} />;
    case "needs_you":
      return <BellDot aria-hidden="true" className={className} />;
    default:
      return null;
  }
}

/** Line 1's trailing status: a soft pill in Needs you, plain text elsewhere. */
function InboxRowStatus({ status }: { status: ChatRowInbox["status"] }) {
  if (status.tone === "warning" || status.tone === "danger") {
    return (
      <span className="flex shrink-0 items-center gap-1" data-inbox-status={status.needsYou}>
        <span
          className={cn(
            "inline-flex min-h-(--text-small--line-height) items-center gap-0.5 rounded-pill px-1.5 font-medium",
            status.tone === "danger"
              ? "bg-status-red-surface text-status-red"
              : "bg-status-warning-surface text-status-warning",
          )}
        >
          <InboxStatusIcon status={status} />
          {status.label}
        </span>
        {status.wait ? <span className="tabular-nums">{status.wait}</span> : null}
      </span>
    );
  }
  return (
    <span className="flex shrink-0 items-center gap-1 tabular-nums" data-inbox-status={status.tone}>
      <InboxStatusIcon status={status} />
      {status.label}
    </span>
  );
}

/**
 * The row's accessible name, title first so a screen reader hears what the
 * row is before where it lives: "Fix the build, aiden, 2h, Unread".
 */
function inboxAccessibleName(title: string, inbox: ChatRowInbox): string {
  return [
    title,
    inbox.meta,
    inbox.status.spoken ?? inbox.status.label,
    inbox.status.wait,
    inbox.unread ? "Unread" : undefined,
  ]
    .filter((part): part is string => Boolean(part?.trim()))
    .join(", ");
}

function InboxChatRow({
  title,
  titleContent,
  inbox,
  icon,
  selected,
  busy,
  shortcutHint,
  shortcutsRevealed,
  ariaKeyShortcuts,
  menu,
  overflowMenuOpen,
  contextMenuRequest,
  onContextMenu,
  onContextMenuOpenChange,
  onOverflowMenuOpenChange,
  onOpen,
  onPointerEnter,
  onFocus,
}: {
  title: string;
  titleContent: React.ReactNode;
  inbox: ChatRowInbox;
  icon?: React.ReactNode;
  selected: boolean;
  busy: boolean;
  shortcutHint?: string;
  shortcutsRevealed: boolean;
  ariaKeyShortcuts?: string;
  menu?: ChatRowMenu;
  overflowMenuOpen: boolean;
  contextMenuRequest: PendingContextMenu | null;
  onContextMenu: (event: React.MouseEvent<HTMLElement>) => void;
  onContextMenuOpenChange: (open: boolean) => void;
  onOverflowMenuOpenChange: (open: boolean) => void;
  onOpen: () => void;
  onPointerEnter?: () => void;
  onFocus?: () => void;
}) {
  const overflowShown = Boolean(menu) && !shortcutsRevealed;
  // A row held in place after it left, or whose host is offline, offers no action.
  const action = shortcutsRevealed || inbox.dimmed ? undefined : inbox.action;
  const ActionIcon = action ? CHAT_ROW_INBOX_ACTIONS[action.kind].icon : null;
  // Room on the right for whichever hover controls the row has.
  const hoverControls = (overflowShown ? 1 : 0) + (action ? 1 : 0);
  const item = (
    <SidebarListItem
      data-roving-item
      data-chat-row-layout="inbox"
      data-inbox-dimmed={inbox.dimmed ? "true" : undefined}
      className={cn(
        "min-h-0 items-stretch py-1.5",
        hoverControls === 1 &&
          "group-hover/chat-row:pr-10 group-focus-within/chat-row:pr-10 group-data-[menu-open=true]/chat-row:pr-10",
        hoverControls === 2 &&
          "group-hover/chat-row:pr-17 group-focus-within/chat-row:pr-17 group-data-[menu-open=true]/chat-row:pr-17",
      )}
      icon={icon}
      aria-busy={busy}
      aria-label={inboxAccessibleName(title, inbox)}
      aria-description={inbox.description}
      aria-keyshortcuts={ariaKeyShortcuts}
      selected={selected}
      onPointerEnter={onPointerEnter}
      onFocus={onFocus}
      onContextMenu={menu ? onContextMenu : undefined}
      onKeyDown={menu ? openContextMenuFromKeyboard : undefined}
      onClick={onOpen}
      title={
        <span className="flex min-w-0 flex-col gap-0.5">
          <span className="flex min-h-(--text-small--line-height) min-w-0 items-center gap-1.5 text-small text-quaternary">
            {inbox.metaIcon ? (
              <span className="flex min-w-0 flex-1 items-center gap-1">
                <span
                  aria-hidden="true"
                  className="grid size-3.5 shrink-0 place-items-center [&>svg]:size-full"
                  data-inbox-meta-icon=""
                >
                  {inbox.metaIcon}
                </span>
                <span className="min-w-0 truncate">{inbox.meta}</span>
              </span>
            ) : (
              <span className="min-w-0 flex-1 truncate">{inbox.meta}</span>
            )}
            {shortcutsRevealed && shortcutHint ? (
              <kbd
                aria-hidden="true"
                data-chat-shortcut-hint="true"
                className="inline-flex min-h-(--text-small--line-height) min-w-7 items-center justify-center rounded-pill bg-control px-1 font-sans text-mini font-medium tabular-nums text-tertiary"
              >
                {shortcutHint}
              </kbd>
            ) : (
              <InboxRowStatus status={inbox.status} />
            )}
          </span>
          <span
            className={cn(
              "block truncate text-[calc(var(--ui-font-size)-1px)] leading-(--text-small--line-height)",
              // Dimmed rows step down the text tokens rather than fading the row.
              inbox.dimmed ? "text-tertiary" : "text-primary",
              inbox.unread && "font-medium",
            )}
            data-inbox-title=""
            data-chat-unread={inbox.unread ? "true" : undefined}
          >
            {titleContent}
          </span>
        </span>
      }
    />
  );
  const row = inbox.description ? <Tooltip content={inbox.description}>{item}</Tooltip> : item;
  return (
    <div
      data-roving-row
      data-menu-open={overflowMenuOpen ? "true" : undefined}
      className="group/chat-row relative"
    >
      {row}
      {menu && contextMenuRequest ? (
        <LazyChatRowContextMenu
          request={contextMenuRequest}
          menu={menu}
          onOpenChange={onContextMenuOpenChange}
        />
      ) : null}
      {action && ActionIcon ? (
        <Button
          variant="transparent"
          size="small"
          iconOnly
          aria-label={`${CHAT_ROW_INBOX_ACTIONS[action.kind].label}: ${title}`}
          title={CHAT_ROW_INBOX_ACTIONS[action.kind].label}
          data-inbox-action={action.kind}
          className={cn(OVERFLOW_TRIGGER_CLASS, overflowShown && "right-9")}
          onClick={(event) => {
            event.stopPropagation();
            action.onSelect();
          }}
        >
          <ActionIcon aria-hidden="true" />
        </Button>
      ) : null}
      {menu && overflowShown ? (
        <SidebarOverflowMenu
          ariaLabel={`More for ${title}`}
          triggerClassName={OVERFLOW_TRIGGER_CLASS}
          contentClassName="w-56"
          onOpenChange={onOverflowMenuOpenChange}
        >
          {() => menu(DropdownMenuItem, DropdownMenuSeparator, DROPDOWN_SUB)}
        </SidebarOverflowMenu>
      ) : null}
    </div>
  );
}
