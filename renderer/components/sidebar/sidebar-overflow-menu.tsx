import * as React from "react";
import { MoreHorizontal } from "lucide-react";
import { Button, DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "../ui";

const VIEWPORT_PADDING = 8;

export interface OverflowMenuPlacement {
  /** Distance from the trigger's right edge to just past the sidebar's right edge. */
  sideOffset: number;
  /** Opens downward from the trigger's top ("start") or upward from its bottom ("end"). */
  align: "start" | "end";
  /** How far the menu's anchored edge moves back inside the viewport. */
  alignOffset: number;
  maxHeight: number;
}

/**
 * Where a sidebar overflow menu opens: to the right of the sidebar, growing
 * away from the nearer viewport edge, kept inside the viewport and scrolling
 * when it would not fit.
 */
export function overflowMenuPlacement(
  trigger: Pick<DOMRect, "top" | "bottom" | "right">,
  sidebar: Pick<DOMRect, "right">,
  viewportHeight: number,
): OverflowMenuPlacement {
  const align = trigger.bottom > viewportHeight / 2 ? "end" : "start";
  const alignOffset =
    align === "end"
      ? Math.max(0, trigger.bottom - (viewportHeight - VIEWPORT_PADDING))
      : Math.max(0, VIEWPORT_PADDING - trigger.top);
  const contentEdge = align === "end" ? trigger.bottom - alignOffset : trigger.top + alignOffset;
  return {
    sideOffset: Math.max(8, Math.ceil(sidebar.right - trigger.right) + 8),
    align,
    alignOffset,
    maxHeight: Math.max(
      1,
      Math.floor(
        align === "end"
          ? contentEdge - VIEWPORT_PADDING
          : viewportHeight - contentEdge - VIEWPORT_PADDING,
      ),
    ),
  };
}

/**
 * A ••• (or custom icon) dropdown that opens past the sidebar's right edge, so
 * its items never cover the rows they act on.
 */
export function SidebarOverflowMenu({
  ariaLabel,
  triggerClassName,
  contentClassName,
  triggerIcon = <MoreHorizontal />,
  onOpenChange,
  children,
}: {
  ariaLabel: string;
  triggerClassName?: string;
  contentClassName: string;
  triggerIcon?: React.ReactNode;
  onOpenChange?: (open: boolean) => void;
  children?: React.ReactNode | (() => React.ReactNode);
}) {
  const triggerRef = React.useRef<HTMLButtonElement>(null);
  const [sideOffset, setSideOffset] = React.useState(8);
  const [contentAlign, setContentAlign] = React.useState<"start" | "end">("start");
  const [contentAlignOffset, setContentAlignOffset] = React.useState(0);
  const [contentMaxHeight, setContentMaxHeight] = React.useState<number>();
  const [mounted, setMounted] = React.useState(false);
  const [open, setOpen] = React.useState(false);
  const onOpenChangeRef = React.useRef(onOpenChange);
  onOpenChangeRef.current = onOpenChange;

  const positionOutsideSidebar = React.useCallback(() => {
    const trigger = triggerRef.current;
    const sidebar = trigger?.closest<HTMLElement>("[data-sidebar]");
    if (!trigger || !sidebar) return;
    const placement = overflowMenuPlacement(
      trigger.getBoundingClientRect(),
      sidebar.getBoundingClientRect(),
      window.innerHeight,
    );
    setSideOffset(placement.sideOffset);
    setContentAlign(placement.align);
    setContentAlignOffset(placement.alignOffset);
    setContentMaxHeight(placement.maxHeight);
  }, []);

  React.useEffect(() => {
    if (!open) return;
    window.addEventListener("resize", positionOutsideSidebar);
    return () => window.removeEventListener("resize", positionOutsideSidebar);
  }, [open, positionOutsideSidebar]);

  const handleOpenChange = React.useCallback(
    (nextOpen: boolean) => {
      setOpen(nextOpen);
      if (nextOpen) positionOutsideSidebar();
      onOpenChangeRef.current?.(nextOpen);
    },
    [positionOutsideSidebar],
  );

  const openMenu = React.useCallback(() => {
    positionOutsideSidebar();
    setMounted(true);
    setOpen(true);
    onOpenChangeRef.current?.(true);
  }, [positionOutsideSidebar]);

  if (!mounted) {
    return (
      <Button
        ref={triggerRef}
        variant="transparent"
        size="small"
        iconOnly
        className={triggerClassName}
        aria-label={ariaLabel}
        aria-haspopup="menu"
        aria-expanded={false}
        data-state="closed"
        onPointerDown={(event) => {
          if (event.button !== 0 || event.ctrlKey) return;
          event.preventDefault();
          openMenu();
        }}
        onClick={openMenu}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " " || event.key === "ArrowDown") {
            event.preventDefault();
            openMenu();
          }
        }}
      >
        {triggerIcon}
      </Button>
    );
  }

  return (
    <DropdownMenu open={open} onOpenChange={handleOpenChange}>
      <DropdownMenuTrigger asChild>
        <Button
          ref={triggerRef}
          variant="transparent"
          size="small"
          iconOnly
          className={triggerClassName}
          aria-label={ariaLabel}
        >
          {triggerIcon}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        side="right"
        align={contentAlign}
        alignOffset={contentAlignOffset}
        sideOffset={sideOffset}
        avoidCollisions={false}
        className={contentClassName}
        style={{ maxHeight: contentMaxHeight, overflowY: "auto" }}
      >
        {open ? (typeof children === "function" ? children() : children) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
