import * as React from "react";
import { ChevronRight } from "lucide-react";
import { isComposingKey } from "../lib/dismiss-key";
import { useLayer, type LayerKind } from "../lib/layer-stack";
import { cn } from "../lib/ui-utils";

/**
 * Escape that cancels an input method's composition keeps the Radix layer
 * open; any other Escape goes to `handler`.
 */
export function keepOpenWhileComposing(
  handler?: (event: KeyboardEvent) => void,
): (event: KeyboardEvent) => void {
  return (event) => {
    if (isComposingKey(event)) event.preventDefault();
    else handler?.(event);
  };
}

type OpenChangeProps = {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
};

/** Tracks a Radix root's open state, controlled or not, and keeps it on the layer stack while open. */
export function useRootLayer(
  { open: openProp, defaultOpen, onOpenChange }: OpenChangeProps,
  kind: LayerKind,
) {
  const [uncontrolledOpen, setUncontrolledOpen] = React.useState(defaultOpen ?? false);
  const open = openProp ?? uncontrolledOpen;
  useLayer(open, kind);
  const handleOpenChange = React.useCallback(
    (next: boolean) => {
      if (openProp === undefined) setUncontrolledOpen(next);
      onOpenChange?.(next);
    },
    [onOpenChange, openProp],
  );
  return { open, onOpenChange: handleOpenChange };
}

export const menuContentClass =
  "z-50 min-w-48 overflow-hidden rounded-popover bg-popover p-1 text-primary shadow-popover outline-none";
// Destructive rows keep their red when highlighted: a deep red fill with
// white text in dark themes rather than the neutral accent highlight.
export const destructiveHighlightClass =
  "data-[highlighted]:bg-fill-danger data-[highlighted]:text-fill-danger-foreground";
export const menuItemClass =
  "relative flex min-h-7 cursor-default select-none items-center gap-2 rounded-lg px-2 py-1 text-regular outline-none transition-colors duration-(--motion-duration) ease-standard data-[highlighted]:bg-fill-accent data-[highlighted]:text-fill-accent-foreground data-[highlighted]:**:text-current data-[disabled]:pointer-events-none data-[disabled]:opacity-45";
export type MenuItemColorProps = { icon?: string; color?: string };

// Red rows ask for confirmation under Live and keep their red when highlighted.
export function menuItemTone(color: string | undefined, className: string | undefined) {
  const destructive = color === "red" || color === "status-red";
  return {
    "data-live-guard": destructive ? ("confirm" as const) : undefined,
    className: cn(
      menuItemClass,
      color === "red" && "text-red",
      color === "status-red" && "text-status-red",
      destructive && destructiveHighlightClass,
      className,
    ),
  };
}

// A submenu row: its trigger highlights while the submenu is open, and its
// chevron points the way the submenu opens.
export const menuSubTriggerClass = cn(
  menuItemClass,
  "data-[state=open]:bg-fill-accent data-[state=open]:text-fill-accent-foreground data-[state=open]:**:text-current",
);
export const menuSubChevron = (
  <ChevronRight aria-hidden="true" className="ml-auto size-3.5 shrink-0 text-tertiary" />
);

/**
 * Whether something outside a closing menu or popover took focus while it
 * closed (a dialog, a field, the composer), so its close auto-focus should
 * leave focus there. Focus on the body, the document, the app's focus root
 * or still inside the closing surface (`event.currentTarget`) didn't move.
 */
export function focusMovedAway(event: Event): boolean {
  const active = document.activeElement;
  const surface = event.currentTarget instanceof Element ? event.currentTarget : null;
  return (
    active instanceof Element &&
    active.isConnected &&
    active !== document.body &&
    active !== document.documentElement &&
    !active.hasAttribute("data-app-focus-root") &&
    !surface?.contains(active)
  );
}

const SurfaceCoveredContext = React.createContext(false);

/**
 * Marks content that is covered: hidden behind something that replaced it (an
 * expanded helper chat over the conversation). Hover cards and tooltips
 * anchored inside render nothing there, since one left open on a hidden anchor
 * would float over what covers it and take the first Esc. A covered surface
 * stays covered inside a nested one, but not inside a dialog or popover opened
 * from it, which is a new surface of its own.
 */
export function SurfaceCovered({
  covered,
  children,
}: {
  covered: boolean;
  children: React.ReactNode;
}) {
  const parent = React.useContext(SurfaceCoveredContext);
  return (
    <SurfaceCoveredContext.Provider value={parent || covered}>
      {children}
    </SurfaceCoveredContext.Provider>
  );
}

/** Starts a new, uncovered surface: dialog and popover content. */
export function UncoveredSurface({ children }: { children: React.ReactNode }) {
  return <SurfaceCoveredContext.Provider value={false}>{children}</SurfaceCoveredContext.Provider>;
}

/** Whether this content sits in a covered surface (see `SurfaceCovered`). */
export function useSurfaceCovered(): boolean {
  return React.useContext(SurfaceCoveredContext);
}

const HoverSurfaceDismissalContext = React.createContext(0);

/**
 * Closes the hover cards and tooltips open inside, once, each time `when`
 * turns true: a side panel floating over the conversation would otherwise
 * leave a card open over it. They open again as usual afterwards.
 */
export function DismissHoverSurfaces({
  when,
  children,
}: {
  when: boolean;
  children: React.ReactNode;
}) {
  const parent = React.useContext(HoverSurfaceDismissalContext);
  const [state, setState] = React.useState({ when, count: 0 });
  let count = state.count;
  if (state.when !== when) {
    count = when ? state.count + 1 : state.count;
    setState({ when, count });
  }
  return (
    <HoverSurfaceDismissalContext.Provider value={parent + count}>
      {children}
    </HoverSurfaceDismissalContext.Provider>
  );
}

/**
 * Open state for a hover card or tooltip root that closes when an enclosing
 * `DismissHoverSurfaces` fires. Works for controlled and uncontrolled roots.
 */
export function useDismissibleHoverOpen({
  open,
  defaultOpen,
  onOpenChange,
}: {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
}): [boolean, (open: boolean) => void] {
  const dismissal = React.useContext(HoverSurfaceDismissalContext);
  const [ownOpen, setOwnOpen] = React.useState(defaultOpen ?? false);
  const shown = open ?? ownOpen;
  const change = React.useCallback(
    (next: boolean) => {
      if (open === undefined) setOwnOpen(next);
      onOpenChange?.(next);
    },
    [open, onOpenChange],
  );
  const seenDismissalRef = React.useRef(dismissal);
  React.useEffect(() => {
    if (seenDismissalRef.current === dismissal) return;
    seenDismissalRef.current = dismissal;
    if (shown) change(false);
  }, [dismissal, shown, change]);
  return [shown, change];
}
