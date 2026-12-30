import * as React from "react";
import { createPortal } from "react-dom";
import { Menu, PanelLeft, Search } from "lucide-react";
import { useCommandHandler, useShortcutBinding, useShortcutLabel } from "../lib/command-system";
import {
  compactSidebarAutoFocusIntent,
  type CompactSidebarAutoFocusIntent,
  type CompactSidebarFocusState,
} from "../lib/compact-sidebar-focus";
import { isEscapeKey } from "../lib/dismiss-key";
import { returnFocus as restoreFocus } from "../lib/focus-return";
import { invoke } from "../lib/ipc-bridge";
import { hasOpenLayer, isOverlayLayer, useLayer } from "../lib/layer-stack";
import { observeResize } from "../lib/observe-resize";
import { cn } from "../lib/ui-utils";
import { useResizeHandle } from "../lib/use-resize-handle";
import { leadingClusterOffset, useWindowChrome, useWindowMenuButton } from "../lib/window-chrome";
import { ariaKeyShortcut } from "../shared/keybindings";
import { SplitViewCollapsedContext, useSplitViewCollapsedHeaderInset } from "./split-view-inset";
import { Button } from "./ui-core";

export { useSplitViewCollapsedHeaderInset };

const SplitContext = React.createContext<{
  collapsed: boolean;
  /** The width the sidebar takes from the content: 0 while collapsed or overlaid. */
  reservedWidth: number;
  /** True on a narrow window, where the open sidebar slides over the content. */
  overlaid: boolean;
  toggle: () => void;
  setCollapsed: (collapsed: boolean) => void;
  leadingAnchor: HTMLDivElement | null;
} | null>(null);

/**
 * The leading sidebar's collapsed state and a setter that persists like the
 * toggle does, for layouts that collapse it for room. Null outside a SplitView.
 */
export function useSplitViewSidebar(): {
  collapsed: boolean;
  /** The width the sidebar takes from the content: 0 while collapsed or overlaid. */
  reservedWidth: number;
  /** True on a narrow window, where the open sidebar slides over the content. */
  overlaid: boolean;
  setCollapsed: (collapsed: boolean) => void;
} | null {
  const context = React.useContext(SplitContext);
  return React.useMemo(
    () =>
      context
        ? {
            collapsed: context.collapsed,
            reservedWidth: context.reservedWidth,
            overlaid: context.overlaid,
            setCollapsed: context.setCollapsed,
          }
        : null,
    [context],
  );
}

type SplitViewProps = React.PropsWithChildren<{
  sidebar: React.ReactNode;
  storageKey: string;
  sidebarSize?: { default: number; min: number; max: number };
  contentModalOpen?: boolean;
}>;

function SplitViewRoot({
  sidebar,
  storageKey,
  sidebarSize,
  contentModalOpen = false,
  children,
}: SplitViewProps) {
  const collapseKey = `${storageKey}.sidebar-collapsed`;
  const widthKey = `${storageKey}.sidebar-width`;
  const limits = sidebarSize ?? { default: 260, min: 220, max: 340 };
  const [collapsed, setCollapsed] = React.useState(
    () => window.innerWidth < 700 || localStorage.getItem(collapseKey) === "1",
  );
  const [viewportWidth, setViewportWidth] = React.useState(() => window.innerWidth);
  const compact = viewportWidth < 700;
  const [width, setWidth] = React.useState(() => {
    const saved = Number(localStorage.getItem(widthKey));
    return Number.isFinite(saved) && saved >= limits.min && saved <= limits.max
      ? saved
      : limits.default;
  });
  const [leadingAnchor, setLeadingAnchor] = React.useState<HTMLDivElement | null>(null);
  const sidebarRef = React.useRef<HTMLElement>(null);
  const contentModalOpenRef = React.useRef(contentModalOpen);
  const previousCompactSidebarFocusStateRef = React.useRef<CompactSidebarFocusState>({
    compact,
    expanded: !collapsed,
    contentModalOpen,
  });
  const compactSidebarFocusIntentRef = React.useRef<CompactSidebarAutoFocusIntent | null>(null);
  React.useLayoutEffect(() => {
    contentModalOpenRef.current = contentModalOpen;
  }, [contentModalOpen]);
  React.useLayoutEffect(() => {
    const next: CompactSidebarFocusState = {
      compact,
      expanded: !collapsed,
      contentModalOpen,
    };
    compactSidebarFocusIntentRef.current = compactSidebarAutoFocusIntent(
      previousCompactSidebarFocusStateRef.current,
      next,
    );
    previousCompactSidebarFocusStateRef.current = next;
  }, [collapsed, compact, contentModalOpen]);
  const toggle = React.useCallback(() => {
    const next = !collapsed;
    localStorage.setItem(collapseKey, next ? "1" : "0");
    setCollapsed(next);
  }, [collapseKey, collapsed]);
  const setPersistedCollapsed = React.useCallback(
    (next: boolean) => {
      localStorage.setItem(collapseKey, next ? "1" : "0");
      setCollapsed(next);
    },
    [collapseKey],
  );
  useCommandHandler("sidebar.toggle", toggle, !contentModalOpen);

  React.useEffect(() => {
    let wasCompact = window.innerWidth < 700;
    if (wasCompact) setCollapsed(true);
    const onResize = () => {
      const nextWidth = window.innerWidth;
      const nextCompact = nextWidth < 700;
      setViewportWidth(nextWidth);
      if (nextCompact && !wasCompact) setCollapsed(true);
      wasCompact = nextCompact;
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const commitWidth = (next: number) => {
    setWidth(next);
    localStorage.setItem(widthKey, String(Math.round(next)));
  };
  // The sidebar is before the divider, so moving it toward the end widens the sidebar.
  const resizeHandle = useResizeHandle({
    orientation: "vertical",
    panel: "start",
    value: width,
    min: limits.min,
    max: limits.max,
    disabled: collapsed || compact || contentModalOpen,
    onResize: setWidth,
    onCommit: commitWidth,
    onToggleCollapse: () => {
      // The divider hides with the sidebar, so focus moves to the toggle that brings it back.
      const divider = document.activeElement;
      toggle();
      requestAnimationFrame(() =>
        restoreFocus([() => leadingAnchor?.querySelector<HTMLElement>("[data-sidebar-toggle]")], {
          closing: divider,
        }),
      );
    },
  });

  const compactOpen = compact && !collapsed && !contentModalOpen;
  const renderedSidebarWidth = collapsed
    ? 0
    : compact
      ? Math.min(width, viewportWidth - 56)
      : width;
  const reservedSidebarWidth = !compact && !collapsed ? width : 0;

  const compactLayer = useLayer(compactOpen, "sheet", {
    onEscape: (event) => {
      event.preventDefault();
      localStorage.setItem(collapseKey, "1");
      setCollapsed(true);
    },
  });

  React.useEffect(() => {
    if (!compactOpen) return;
    const previousFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const focusableSelector =
      "button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), [tabindex]:not([tabindex='-1'])";
    const getFocusable = () =>
      [
        ...Array.from(sidebarRef.current?.querySelectorAll<HTMLElement>(focusableSelector) ?? []),
        ...Array.from(leadingAnchor?.querySelectorAll<HTMLElement>(focusableSelector) ?? []),
      ].filter((element) => element.offsetParent !== null);
    const frame =
      compactSidebarFocusIntentRef.current === "first-control"
        ? requestAnimationFrame(() => {
            // A dialog that was already open keeps focus when the window narrows.
            if (compactLayer.isTop() && !leadingAnchor?.contains(previousFocus))
              getFocusable()[0]?.focus();
          })
        : null;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.key !== "Tab" || !compactLayer.isTop()) return;
      const focusable = getFocusable();
      if (focusable.length === 0) return;
      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      const active = document.activeElement;
      if (event.shiftKey && (active === first || !focusable.includes(active as HTMLElement))) {
        event.preventDefault();
        last.focus();
      } else if (
        !event.shiftKey &&
        (active === last || !focusable.includes(active as HTMLElement))
      ) {
        event.preventDefault();
        first.focus();
      }
    };
    const sidebarElement = sidebarRef.current;
    document.addEventListener("keydown", onKeyDown);
    return () => {
      if (frame !== null) cancelAnimationFrame(frame);
      document.removeEventListener("keydown", onKeyDown);
      if (!contentModalOpenRef.current && !hasOpenLayer(isOverlayLayer) && previousFocus)
        requestAnimationFrame(() => restoreFocus([previousFocus], { closing: sidebarElement }));
    };
  }, [compactLayer, compactOpen, leadingAnchor]);

  const chrome = useWindowChrome();
  const splitContext = React.useMemo(
    () => ({
      collapsed,
      reservedWidth: reservedSidebarWidth,
      overlaid: compact,
      toggle,
      setCollapsed: setPersistedCollapsed,
      leadingAnchor,
    }),
    [collapsed, reservedSidebarWidth, compact, toggle, setPersistedCollapsed, leadingAnchor],
  );

  return (
    <SplitContext.Provider value={splitContext}>
      <SplitViewCollapsedContext.Provider value={collapsed}>
        <div
          data-compact-sidebar-open={compactOpen ? "true" : "false"}
          className="relative flex h-screen min-h-0 w-full overflow-hidden text-primary"
        >
          {compactOpen ? (
            <button
              type="button"
              aria-label="Close sidebar"
              data-shape="flush"
              onClick={toggle}
              tabIndex={-1}
              className="absolute inset-0 z-20 cursor-default bg-scrim outline-none backdrop-blur-[1px] transition-opacity duration-(--motion-duration) ease-standard"
            />
          ) : null}
          <aside
            ref={sidebarRef}
            inert={collapsed || contentModalOpen ? true : undefined}
            aria-hidden={collapsed || contentModalOpen ? true : undefined}
            className={cn(
              "absolute inset-y-0 left-0 z-10 h-full overflow-hidden bg-sidebar transition-[width,opacity] duration-300 ease-emphasized motion-reduce:transition-none",
              compact && !collapsed && "z-30 shadow-dialog",
            )}
            style={{
              width: renderedSidebarWidth,
              opacity: collapsed ? 0 : 1,
              pointerEvents: collapsed || contentModalOpen ? "none" : "auto",
            }}
          >
            <div
              style={{ width: compact ? Math.min(width, viewportWidth - 56) : width }}
              className="h-full"
            >
              {sidebar}
            </div>
          </aside>
          <div
            aria-hidden="true"
            className="h-full shrink-0 transition-[width] duration-300 ease-emphasized motion-reduce:transition-none"
            style={{ width: reservedSidebarWidth }}
          />
          <div
            {...resizeHandle}
            aria-label="Resize sidebar"
            className={cn(
              "relative z-20 -mx-[3px] w-[7px] shrink-0 cursor-col-resize outline-none before:absolute before:inset-y-0 before:left-[3px] before:w-px before:bg-separator hover:before:bg-primary/20 focus-visible:before:w-0.5 focus-visible:before:bg-focus-ring",
              (collapsed || compact || contentModalOpen) && "pointer-events-none opacity-0",
            )}
          />
          <main
            inert={compactOpen ? true : undefined}
            aria-hidden={compactOpen ? true : undefined}
            className="relative z-0 min-w-0 flex-1 bg-background"
          >
            {children}
          </main>
          <div
            ref={setLeadingAnchor}
            inert={contentModalOpen ? true : undefined}
            aria-hidden={contentModalOpen ? true : undefined}
            data-leading-cluster
            className={cn(
              "absolute top-0 z-40 flex h-13 items-center gap-0.5",
              contentModalOpen && "pointer-events-none",
            )}
            style={{ left: leadingClusterOffset(chrome) }}
          />
        </div>
      </SplitViewCollapsedContext.Provider>
    </SplitContext.Provider>
  );
}

/**
 * Linux main menu: when there is no persistent desktop menu bar (Aiden's own
 * title bar, or a tiling WM with an auto-hidden menu bar), this opens the same
 * File, Edit, View, Go, Chat, Window and Help menus as a popup.
 */
function WindowMenuButton() {
  const open = (event: React.MouseEvent<HTMLButtonElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    void invoke<boolean>("app:window:showMenu", { x: rect.left, y: rect.bottom + 4 }).catch(() => {
      void import("./ui-toast").then(({ toast }) => {
        toast.error("Aiden couldn't open the menu.");
      });
    });
  };
  return (
    <Button
      iconOnly
      size="small"
      variant="bar"
      data-window-menu
      className="no-drag"
      aria-label="Main menu"
      aria-haspopup="menu"
      title="Main menu"
      onClick={open}
    >
      <Menu />
    </Button>
  );
}

/**
 * The sidebar toggle, portaled beside the window controls so it stays put
 * whether the sidebar is open or collapsed. `children` follow it in the same
 * cluster (history navigation). With Aiden's Linux title bar the main menu
 * button leads the cluster.
 */
function SidebarToggle({ children }: { children?: React.ReactNode }) {
  const context = React.useContext(SplitContext);
  const hasMenuButton = useWindowMenuButton();
  const shortcut = useShortcutLabel("sidebar.toggle");
  const shortcutBinding = useShortcutBinding("sidebar.toggle");
  if (!context) return null;
  const cluster = (
    <>
      {hasMenuButton ? <WindowMenuButton /> : null}
      <Button
        iconOnly
        size="small"
        variant="bar"
        onClick={context.toggle}
        data-sidebar-toggle
        aria-label={context.collapsed ? "Show sidebar" : "Hide sidebar"}
        aria-keyshortcuts={ariaKeyShortcut(shortcutBinding)}
        aria-pressed={!context.collapsed}
        title={`Toggle sidebar (${shortcut})`}
        // The open sidebar is its own state cue; keep the toggle quiet.
        className="no-drag aria-pressed:bg-transparent aria-pressed:text-toolbar-icon aria-pressed:hover:bg-list-hover aria-pressed:hover:text-primary"
      >
        <PanelLeft />
      </Button>
      {children}
    </>
  );
  return context.leadingAnchor ? createPortal(cluster, context.leadingAnchor) : null;
}

export const SplitView = Object.assign(SplitViewRoot, { SidebarToggle });

export interface SidebarScrollStore {
  getViewport: () => HTMLDivElement | null;
  subscribe: (listener: () => void) => () => void;
  notify: () => void;
}

const SidebarScrollContext = React.createContext<SidebarScrollStore | null>(null);

export function useSidebarScrollStore(): SidebarScrollStore | null {
  return React.useContext(SidebarScrollContext);
}

function createSidebarScrollStore(
  viewportRef: React.RefObject<HTMLDivElement | null>,
): SidebarScrollStore {
  const listeners = new Set<() => void>();
  return {
    getViewport: () => viewportRef.current,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    notify: () => {
      for (const listener of listeners) listener();
    },
  };
}

export function Sidebar({
  searchable,
  searchPlaceholder,
  searchValue,
  onSearchChange,
  actions,
  footer,
  belowList,
  listRegionRef,
  children,
}: React.PropsWithChildren<{
  searchable?: boolean;
  searchPlaceholder?: string;
  searchValue?: string;
  onSearchChange?: (value: string) => void;
  actions?: React.ReactNode;
  footer?: React.ReactNode;
  /** Pinned under the scrolling list, above the footer; it doesn't scroll with the list. */
  belowList?: React.ReactNode;
  /** The scrolling list and `belowList` together, for keyboard movement that spans both. */
  listRegionRef?: React.Ref<HTMLDivElement>;
}>) {
  const split = React.useContext(SplitContext);
  const viewport = React.useRef<HTMLDivElement>(null);
  const [scrollStore] = React.useState(() => createSidebarScrollStore(viewport));
  const [atTop, setAtTop] = React.useState(true);
  const [atBottom, setAtBottom] = React.useState(true);
  const updateScrollEdges = React.useCallback((element = viewport.current) => {
    if (!element) return;
    setAtTop(element.scrollTop < 2);
    setAtBottom(element.scrollHeight - element.scrollTop - element.clientHeight < 2);
  }, []);

  React.useLayoutEffect(() => {
    const element = viewport.current;
    if (!element) return;
    const onResize = () => {
      updateScrollEdges(element);
      scrollStore.notify();
    };
    onResize();
    const stopViewport = observeResize(element, onResize);
    const childSubscriptions = new Map<Element, () => void>();
    const syncChildren = () => {
      const currentChildren = new Set<Element>();
      for (const child of element.children) {
        if (child instanceof HTMLElement) {
          currentChildren.add(child);
          if (!childSubscriptions.has(child)) {
            childSubscriptions.set(child, observeResize(child, onResize));
          }
        }
      }
      for (const [child, unsubscribe] of childSubscriptions) {
        if (!currentChildren.has(child)) {
          unsubscribe();
          childSubscriptions.delete(child);
        }
      }
    };
    syncChildren();
    const mutationObserver = new MutationObserver(() => {
      syncChildren();
      onResize();
    });
    // Direct child sections already observe their own height via observeResize.
    mutationObserver.observe(element, { childList: true });
    return () => {
      stopViewport();
      for (const unsubscribe of childSubscriptions.values()) unsubscribe();
      childSubscriptions.clear();
      mutationObserver.disconnect();
    };
  }, [scrollStore, updateScrollEdges]);

  return (
    <div
      data-sidebar
      data-focus-region="sidebar"
      className={cn(
        "relative flex h-full min-h-0 flex-col overflow-hidden",
        split?.overlaid ? "glass-surface" : "bg-sidebar",
      )}
    >
      <div className="drag-region flex h-13 shrink-0 items-center justify-end px-3">{actions}</div>
      {searchable ? (
        <div className="px-3 pb-3">
          <label className="flex h-8 items-center gap-2 rounded-pill border border-transparent bg-input px-2.5 transition-[background-color,border-color,box-shadow] duration-(--motion-duration) ease-standard hover:bg-control/70 focus-within:bg-control">
            <Search className="size-4 shrink-0 text-tertiary" />
            <input
              type="search"
              value={searchValue}
              onChange={(event) => onSearchChange?.(event.target.value)}
              onKeyDown={(event) => {
                if (isEscapeKey(event) && searchValue) {
                  event.preventDefault();
                  event.stopPropagation();
                  onSearchChange?.("");
                  event.currentTarget.blur();
                }
              }}
              placeholder={searchPlaceholder ?? "Search"}
              aria-label={searchPlaceholder ?? "Search"}
              className="h-full min-w-0 flex-1 bg-transparent text-regular text-primary outline-none placeholder:text-tertiary"
            />
          </label>
        </div>
      ) : null}
      <SidebarScrollContext.Provider value={scrollStore}>
        <div ref={listRegionRef} className="flex min-h-0 flex-1 flex-col">
          <div
            ref={viewport}
            data-sidebar-scroll=""
            data-scroll-top={atTop}
            data-scroll-bottom={atBottom}
            className="scroll-edge-mask dimmable -mt-1 min-h-0 flex-1 overflow-y-auto pt-1"
            onScroll={(event) => {
              updateScrollEdges(event.currentTarget);
              scrollStore.notify();
            }}
          >
            {children}
          </div>
          {belowList}
        </div>
      </SidebarScrollContext.Provider>
      {footer}
    </div>
  );
}

export const SidebarFooter = ({ className, ...props }: React.HTMLAttributes<HTMLDivElement>) => (
  <div
    className={cn(
      "relative shrink-0 px-2 pb-2 before:pointer-events-none before:absolute before:inset-x-0 before:-top-10 before:h-10 before:bg-gradient-to-t before:from-sidebar before:to-transparent",
      className,
    )}
    {...props}
  />
);

export const SidebarList = ({ className, ...props }: React.ComponentProps<"div">) => (
  <div className={cn("flex flex-col px-2.5 pb-3", className)} {...props} />
);

export function SidebarListGroup({
  title,
  className,
  children,
}: React.PropsWithChildren<{ title?: React.ReactNode; className?: string }>) {
  return (
    <div className={cn("mt-5 first:mt-0", className)}>
      {title ? (
        <div className="mb-1.5 px-2.5 text-small-strong font-medium text-tertiary">{title}</div>
      ) : null}
      <div className="flex flex-col gap-0.5">{children}</div>
    </div>
  );
}

export function SidebarListItem({
  icon,
  title,
  trailing,
  selected,
  className,
  ...props
}: Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, "title"> & {
  icon?: React.ReactNode;
  title: React.ReactNode;
  trailing?: React.ReactNode;
  selected?: boolean;
}) {
  return (
    <button
      type="button"
      aria-current={selected ? "page" : undefined}
      className={cn(
        "flex min-h-9 w-full cursor-default items-center gap-2.5 rounded-control px-2.5 py-1.5 text-left text-regular text-primary outline-none transition-[background-color] duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection focus-visible:outline-none",
        selected && "bg-list-selection hover:bg-list-selection focus-visible:bg-list-selection",
        className,
      )}
      {...props}
    >
      {icon ? (
        <span className="flex shrink-0 text-secondary [&_svg:not([class*='size-'])]:size-4.5">
          {icon}
        </span>
      ) : null}
      <span className="min-w-0 flex-1 truncate">{title}</span>
      {trailing !== undefined && trailing !== null ? (
        // Hidden when every trailing child renders nothing, so no stray gap.
        <span className="flex shrink-0 items-center gap-1 empty:hidden">{trailing}</span>
      ) : null}
    </button>
  );
}
