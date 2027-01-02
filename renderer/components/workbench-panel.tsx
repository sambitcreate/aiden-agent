import * as React from "react";
import { List, PanelRightClose, Plus, X } from "lucide-react";
import { Button } from "./ui-core";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "./ui-overlays";
import { BrowserMenuButton } from "./browser-menu-button";
import { cn } from "../lib/ui-utils";
import { observeResize } from "../lib/observe-resize";
import { useResizeHandle } from "../lib/use-resize-handle";
import { useShortcutBinding, useShortcutLabel } from "../lib/command-system";
import { ariaKeyShortcut } from "../shared/keybindings";
import {
  resolveEnvironmentPanelResizeBounds,
  type PanelWidthBounds,
} from "../lib/environment-panel-layout";
import { useWorkbenchWidth, type WorkbenchWidthState } from "../lib/workbench-width";
import { useTrailingWindowControlsClearance } from "../lib/window-chrome";

export { useWorkbenchWidth, type WorkbenchWidthState };

/**
 * One entry in the workbench tab strip. Several tabs may show the same view
 * (each browser page and device viewer is its own tab over one view).
 */
export interface WorkbenchTab {
  /** Unique in the strip: the React key and the "Open tabs" entry. */
  id: string;
  /** The view this tab shows; ids are `${idPrefix}-${viewId}-tab` and `-panel`. */
  viewId: string;
  label: string;
  icon?: React.ComponentType<{ className?: string }>;
  selected: boolean;
  /** Defaults to true. A fixed tab gets no close button and ignores Delete. */
  closable?: boolean;
  /** Tooltip; defaults to the label. */
  title?: string;
  /** F2 and double-click call this. */
  onRename?: () => void;
  /** Replaces the tab button while a rename is in progress. */
  editor?: React.ReactNode;
  /** Wraps the tab button, for example in a context menu. */
  wrap?: (tabButton: React.ReactElement) => React.ReactNode;
  /** Extra `data-*` attributes on the tab's wrapper and its "Open tabs" menu item. */
  dataAttributes?: Readonly<Record<`data-${string}`, string | undefined>>;
}

export interface WorkbenchTabStripProps<T extends WorkbenchTab> {
  tabs: readonly T[];
  idPrefix: string;
  tabListLabel: string;
  /** The panel is busy (for example a long-running operation): tab navigation is disabled, Close panel is not. */
  busy?: boolean;
  activeTabRef: React.RefObject<HTMLButtonElement | null>;
  onSelectTab: (tab: T) => void;
  onCloseTab: (tab: T) => void;
  /** The launcher hook point. Without it the strip has no "+" button. */
  newTab?: { label: string; onOpen: () => void };
  /** The "Open tabs" list, for strips whose tabs can overflow. Defaults to shown. */
  tabMenu?: boolean;
  /** False once the owning surface closes or is covered; its native Open tabs menu goes with it. */
  presented?: boolean;
  closeLabel: string;
  /** Shown as `${closeTitle} (${shortcut})` with the `environment.toggle` binding. */
  closeTitle: string;
  onClose: () => void;
}

/** How wide the strip's edge fades, and how far a revealed tab stays clear of them. */
const TAB_FADE_PX = 16;

/**
 * Puts focus back on the strip's selected tab once the frame after a tab action
 * has rendered. That frame can come late (an open native menu, a busy renderer),
 * and by then the person may have moved on: focus that has gone somewhere outside
 * the strip stays there. Nothing focused, or focus still in the strip, is restored.
 */
export function focusStripTabNextFrame(activeTabRef: React.RefObject<HTMLElement | null>): void {
  requestAnimationFrame(() => {
    const tab = activeTabRef.current;
    if (!tab?.isConnected) return;
    const active = document.activeElement;
    const strip = tab.closest("[data-workbench-strip]");
    if (
      active instanceof HTMLElement &&
      active !== document.body &&
      strip &&
      !strip.contains(active)
    )
      return;
    tab.focus();
  });
}

export function WorkbenchTabStrip<T extends WorkbenchTab>({
  tabs,
  idPrefix,
  tabListLabel,
  busy = false,
  activeTabRef,
  onSelectTab,
  onCloseTab,
  newTab,
  tabMenu = true,
  presented = true,
  closeLabel,
  closeTitle,
  onClose,
}: WorkbenchTabStripProps<T>) {
  const toggleShortcut = useShortcutLabel("environment.toggle");
  const toggleShortcutBinding = useShortcutBinding("environment.toggle");
  const selectedBrowser = tabs.find((entry) => entry.selected && entry.viewId === "browser");
  const tabMenuSelectionRef = React.useRef(false);
  const headerRef = React.useRef<HTMLElement>(null);
  const listRef = React.useRef<HTMLDivElement>(null);
  const trailingClearance = useTrailingWindowControlsClearance(headerRef);
  const selectedId = tabs.find((entry) => entry.selected)?.id;
  // Which edges have tabs scrolled past them: those edges fade, so a tab cut
  // by the edge reads as more to scroll rather than a clipped label.
  const [fade, setFade] = React.useState({ start: false, end: false });
  const measureFade = React.useCallback(() => {
    const list = listRef.current;
    if (!list) return;
    const start = list.scrollLeft > 1;
    const end = list.scrollLeft + list.clientWidth < list.scrollWidth - 1;
    setFade((current) =>
      current.start === start && current.end === end ? current : { start, end },
    );
  }, []);
  // The strip scrolls when its tabs outgrow the panel: keep the selected one in view, clear
  // of the faded edge, so a tab opened by a link or restored at launch is never hidden.
  React.useLayoutEffect(() => {
    const list = listRef.current;
    const tab = activeTabRef.current?.closest<HTMLElement>('[role="tablist"] > *');
    if (list && tab && selectedId !== undefined) {
      const listBox = list.getBoundingClientRect();
      const tabBox = tab.getBoundingClientRect();
      if (tabBox.left < listBox.left + TAB_FADE_PX)
        list.scrollLeft = Math.max(0, list.scrollLeft - (listBox.left + TAB_FADE_PX - tabBox.left));
      else if (tabBox.right > listBox.right - TAB_FADE_PX)
        list.scrollLeft += tabBox.right - (listBox.right - TAB_FADE_PX);
    }
    measureFade();
  }, [activeTabRef, selectedId, tabs.length, measureFade]);
  React.useEffect(() => {
    const list = listRef.current;
    if (!list) return;
    return observeResize(list, measureFade);
  }, [measureFade]);
  const fadeMask =
    fade.start || fade.end
      ? `linear-gradient(to right, ${fade.start ? "transparent" : "black"} 0, black ${TAB_FADE_PX}px, black calc(100% - ${TAB_FADE_PX}px), ${fade.end ? "transparent" : "black"} 100%)`
      : undefined;
  return (
    <header
      ref={headerRef}
      data-workbench-strip
      className="drag-region flex h-13 shrink-0 items-center gap-1 border-b border-separator px-2"
      style={trailingClearance ? { paddingRight: trailingClearance + 4 } : undefined}
    >
      <div
        ref={listRef}
        onScroll={measureFade}
        style={fadeMask ? { maskImage: fadeMask, WebkitMaskImage: fadeMask } : undefined}
        data-fade-start={fade.start || undefined}
        data-fade-end={fade.end || undefined}
        className="no-drag -mx-1 flex min-w-0 flex-1 gap-1 overflow-x-auto p-1"
        role="tablist"
        aria-label={tabListLabel}
      >
        {tabs.map((entry, index) => {
          const Icon = entry.icon;
          const closable = entry.closable !== false;
          const tabButton = (
            <Button
              ref={entry.selected ? activeTabRef : undefined}
              id={entry.selected ? `${idPrefix}-${entry.viewId}-tab` : undefined}
              variant="transparent"
              size="small"
              role="tab"
              tabIndex={entry.selected ? 0 : -1}
              aria-selected={entry.selected}
              aria-controls={`${idPrefix}-${entry.viewId}-panel`}
              title={entry.title ?? entry.label}
              disabled={busy}
              onClick={() => onSelectTab(entry)}
              onDoubleClick={entry.onRename}
              onKeyDown={(event) => {
                if (event.key === "Delete") {
                  event.preventDefault();
                  if (closable) onCloseTab(entry);
                  return;
                }
                if (event.key === "F2" && entry.onRename) {
                  event.preventDefault();
                  entry.onRename();
                  return;
                }
                if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
                event.preventDefault();
                const next =
                  event.key === "Home"
                    ? 0
                    : event.key === "End"
                      ? tabs.length - 1
                      : (index + (event.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length;
                onSelectTab(tabs[next]);
              }}
            >
              {Icon ? <Icon className="size-4 shrink-0" /> : null}
              <span className="max-w-32 truncate">{entry.label}</span>
            </Button>
          );
          return (
            <div
              key={entry.id}
              {...entry.dataAttributes}
              className={cn(
                "flex min-w-0 shrink-0 items-center rounded-control",
                entry.selected && "bg-list-selection",
              )}
            >
              {entry.editor ?? (entry.wrap ? entry.wrap(tabButton) : tabButton)}
              {closable ? (
                <Button
                  variant="transparent"
                  size="small"
                  iconOnly
                  disabled={busy}
                  aria-label={`Close ${entry.label} tab`}
                  onClick={() => onCloseTab(entry)}
                >
                  <X className="size-3" />
                </Button>
              ) : null}
            </div>
          );
        })}
      </div>
      {newTab ? (
        <Button
          variant="transparent"
          size="small"
          iconOnly
          className="no-drag"
          disabled={busy}
          aria-label={newTab.label}
          onClick={newTab.onOpen}
        >
          <Plus />
        </Button>
      ) : null}
      {tabMenu && selectedBrowser ? (
        <BrowserMenuButton
          scope={JSON.stringify([selectedBrowser.id, presented])}
          iconOnly
          className="no-drag"
          aria-label="Open tabs"
          options={tabs.map((entry) => ({
            label: entry.label,
            checked: entry.selected,
            disabled: busy,
            select: () => {
              onSelectTab(entry);
              focusStripTabNextFrame(activeTabRef);
            },
          }))}
        >
          <List />
        </BrowserMenuButton>
      ) : tabMenu ? (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="transparent"
              size="small"
              iconOnly
              className="no-drag"
              aria-label="Open tabs"
            >
              <List />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent
            align="end"
            onCloseAutoFocus={(event) => {
              if (tabMenuSelectionRef.current) {
                event.preventDefault();
                tabMenuSelectionRef.current = false;
                focusStripTabNextFrame(activeTabRef);
              }
            }}
          >
            {tabs.map((entry) => (
              <DropdownMenuItem
                key={entry.id}
                {...entry.dataAttributes}
                disabled={busy}
                onSelect={() => {
                  tabMenuSelectionRef.current = true;
                  onSelectTab(entry);
                }}
              >
                {entry.label}
              </DropdownMenuItem>
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
      ) : null}
      <Button
        variant="transparent"
        size="small"
        iconOnly
        onClick={onClose}
        aria-label={closeLabel}
        aria-keyshortcuts={ariaKeyShortcut(toggleShortcutBinding)}
        title={`${closeTitle} (${toggleShortcut})`}
        className="no-drag"
      >
        <PanelRightClose />
      </Button>
    </header>
  );
}

export interface WorkbenchViewContext {
  /** The surface is open and in front. */
  presented: boolean;
  /** This view is the selected one. */
  selected: boolean;
  /** The rendered surface width, for compact layouts. */
  width: number;
}

export interface WorkbenchView {
  id: string;
  /** Defaults to `"tabpanel"`. Use `"region"` for sub-views that are not owned by a `role="tab"`. */
  role?: "tabpanel" | "region";
  /** Overrides `${idPrefix}-${id}-tab` when a sub-view is labelled by a heading instead of a tab. */
  labelledBy?: string;
  /**
   * Called as a plain function inside WorkbenchPanel's render, NOT mounted as a component.
   * Do not call hooks here; return an element (e.g. `<BotActivityView />`) whose component owns any hooks.
   */
  render: (context: WorkbenchViewContext) => React.ReactNode;
}

export interface WorkbenchPanelProps<T extends WorkbenchTab> extends Omit<
  WorkbenchTabStripProps<T>,
  "activeTabRef"
> {
  id: string;
  /**
   * `data-environment-surface`: the workspace's focus and Escape rules act on
   * "tools". Another workbench (the Bot panel) names its own surface.
   */
  surface?: string;
  label: string;
  resizeLabel: string;
  open: boolean;
  /** Open and not covered by a surface stacked in front of it. */
  presented: boolean;
  inline: boolean;
  width: number;
  containerWidth: number;
  /** The surface's own width range; the workspace Environment panel's by default. */
  widthBounds?: PanelWidthBounds;
  resizing: boolean;
  onResizingChange: (resizing: boolean) => void;
  /** Live width while dragging, already clamped. */
  onWidthChange: (width: number) => void;
  /** Final width after a drag or a key, already clamped; persist it. */
  onWidthCommit: (width: number) => void;
  onActivate?: () => void;
  /** Every view stays mounted; only `selectedViewId` is visible. */
  views: readonly WorkbenchView[];
  selectedViewId: string;
  /** Shown above every view, such as a card the floating panel would otherwise cover. */
  notice?: React.ReactNode;
  /** Optional custom header replacing the default WorkbenchTabStrip (used by the Bot inspector panel). */
  header?: React.ReactNode;
  activeTabRef?: React.RefObject<HTMLButtonElement | null>;
  surfaceRef?: React.RefObject<HTMLElement | null>;
}

export function WorkbenchPanel<T extends WorkbenchTab>({
  id,
  surface = "tools",
  label,
  resizeLabel,
  open,
  presented,
  inline,
  width,
  containerWidth,
  widthBounds,
  resizing,
  onResizingChange,
  onWidthChange,
  onWidthCommit,
  onActivate,
  views,
  selectedViewId,
  notice,
  header,
  activeTabRef: providedActiveTabRef,
  surfaceRef: providedSurfaceRef,
  tabs,
  idPrefix,
  tabListLabel,
  busy,
  onSelectTab,
  onCloseTab,
  newTab,
  tabMenu,
  closeLabel,
  closeTitle,
  onClose,
}: WorkbenchPanelProps<T>) {
  const ownActiveTabRef = React.useRef<HTMLButtonElement | null>(null);
  const ownSurfaceRef = React.useRef<HTMLElement | null>(null);
  const activeTabRef = providedActiveTabRef ?? ownActiveTabRef;
  const surfaceRef = providedSurfaceRef ?? ownSurfaceRef;
  const resizeBounds = resolveEnvironmentPanelResizeBounds(containerWidth, inline, widthBounds);
  // The panel is after the divider, so moving the divider toward the start widens it.
  const resizeHandle = useResizeHandle({
    orientation: "vertical",
    panel: "end",
    value: width,
    min: resizeBounds.min,
    max: resizeBounds.max,
    disabled: !open,
    onResize: onWidthChange,
    onCommit: onWidthCommit,
    onResizingChange,
    onToggleCollapse: onClose,
  });

  return (
    <aside
      ref={surfaceRef}
      id={id}
      data-environment-surface={surface}
      data-focus-region="panel"
      data-surface-mode={inline ? "tools-pinned" : "tools-floating"}
      data-state={open ? (presented ? "open" : "covered") : "closed"}
      inert={!presented ? true : undefined}
      aria-hidden={!presented ? true : undefined}
      aria-label={label}
      onFocusCapture={onActivate}
      onPointerDownCapture={onActivate}
      className={cn(
        // The panel itself does not clip, so its divider can straddle the edge;
        // the inner column below clips the content and the rounded corners.
        "environment-panel absolute z-30 flex min-h-0 flex-col bg-popover text-primary",
        inline
          ? "inset-y-0 right-0 border-l border-separator"
          : "bottom-3 right-3 rounded-sheet shadow-dialog",
        // Float below the top bar so its tool buttons stay reachable, like Quick View.
        !inline && "top-14",
        resizing
          ? "transition-none"
          : "transition-[width,opacity,transform] duration-(--motion-large-duration) ease-emphasized motion-reduce:transition-none",
        (!open || !presented) && !inline && "translate-x-[calc(100%+0.75rem)]",
      )}
      style={{
        width: open ? width : inline ? 0 : width,
        opacity: open && presented ? 1 : 0,
        pointerEvents: open && presented ? "auto" : "none",
      }}
    >
      {/* The divider's 8px target straddles the panel's edge: 4px over the
          chat beside it and 4px over the panel. It stays first in the panel so
          Tab still reaches it before the tabs. */}
      <div
        {...resizeHandle}
        aria-label={resizeLabel}
        className={cn(
          "absolute inset-y-0 left-0 z-40 -ml-1 w-2 cursor-col-resize outline-none before:absolute before:left-1 before:w-px before:bg-separator hover:before:bg-primary/20 focus-visible:before:w-0.5 focus-visible:before:bg-focus-ring",
          // The floating panel's line stops where its rounded corners begin.
          inline ? "before:inset-y-0" : "before:inset-y-(--radius-sheet)",
        )}
      />

      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden rounded-[inherit]">
        {header ?? (
          <WorkbenchTabStrip
            tabs={tabs}
            idPrefix={idPrefix}
            tabListLabel={tabListLabel}
            busy={busy}
            activeTabRef={activeTabRef}
            onSelectTab={onSelectTab}
            onCloseTab={onCloseTab}
            newTab={newTab}
            tabMenu={tabMenu}
            presented={presented}
            closeLabel={closeLabel}
            closeTitle={closeTitle}
            onClose={onClose}
          />
        )}

        {notice}

        <div className="min-h-0 flex-1 @container">
          {views.map((view) => {
            const selected = view.id === selectedViewId;
            return (
              <div
                key={view.id}
                id={`${idPrefix}-${view.id}-panel`}
                role={view.role ?? "tabpanel"}
                aria-labelledby={view.labelledBy ?? `${idPrefix}-${view.id}-tab`}
                hidden={!selected}
                className="h-full min-h-0"
              >
                {view.render({ presented, selected, width })}
              </div>
            );
          })}
        </div>
      </div>

      {/* Window-drag areas take the mouse ahead of the page, whatever sits on
          top: Electron applies drag and no-drag areas in document order, so
          the tab strip above (a drag area) would keep the divider's top from
          taking a press. This strip comes after it and marks the divider's
          box no-drag again. It takes no pointer events itself, so presses
          still reach the divider. Only an open, uncovered panel adds it, since
          a hidden one would still leave the window undraggable there. */}
      {open && presented ? (
        <div
          aria-hidden="true"
          data-resize-divider-no-drag=""
          className="no-drag pointer-events-none absolute inset-y-0 left-0 -ml-1 w-2"
        />
      ) : null}
    </aside>
  );
}
