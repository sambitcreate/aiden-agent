import * as React from "react";
import { Popover as PopoverPrimitive } from "radix-ui";
import { Info } from "lucide-react";
import { isRestoringFocus, returnFocus } from "../lib/focus-return";
import { cn } from "../lib/ui-utils";
import {
  keepOpenWhileComposing,
  useDismissibleHoverOpen,
  useSurfaceCovered,
} from "./ui-overlay-core";

/** Pointer rest before a hovered hint opens, and grace before it closes. */
const OPEN_DELAY_MS = 250;
const CLOSE_DELAY_MS = 300;

/**
 * A small ⓘ button that explains one thing in at most two short sentences.
 *
 * It opens on hover (after a short delay) and on keyboard focus without taking
 * focus, and click, Enter or Space pins it open until the next press, Escape,
 * blur or an outside click. Use it only where a concise explanation would
 * otherwise be a paragraph on the page.
 */
export function InfoHint({
  topic,
  children,
  side = "bottom",
  align = "start",
  className,
}: {
  /** What the hint explains; the button is named "About <topic>". */
  topic: string;
  children: React.ReactNode;
  side?: "top" | "right" | "bottom" | "left";
  align?: "start" | "center" | "end";
  className?: string;
}) {
  const covered = useSurfaceCovered();
  // A pinned hint (opened by click, Enter or Space) ignores pointer leave.
  const pinnedRef = React.useRef(false);
  const timerRef = React.useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const triggerRef = React.useRef<HTMLButtonElement | null>(null);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const contentHadFocusRef = React.useRef(false);
  const contentId = React.useId();

  const clearTimer = React.useCallback(() => {
    clearTimeout(timerRef.current);
    timerRef.current = undefined;
  }, []);

  const handleOpenChange = React.useCallback(
    (next: boolean) => {
      if (next) return;
      clearTimer();
      pinnedRef.current = false;
      // Pressing the hint's text moves focus into it. Hand focus back before the text goes,
      // counting focus still inside the unmounting content as lost so the app focus fallback can run.
      const content = contentRef.current;
      const hadFocus =
        contentHadFocusRef.current || Boolean(content?.contains(document.activeElement));
      contentHadFocusRef.current = false;
      if (hadFocus) {
        returnFocus([triggerRef.current], { region: null, closing: content });
      }
    },
    [clearTimer],
  );

  const [open, setOpen] = useDismissibleHoverOpen({ onOpenChange: handleOpenChange });
  const isOpen = open && !covered;

  const show = (pinned: boolean) => {
    if (covered) return;
    clearTimer();
    if (pinned) pinnedRef.current = true;
    setOpen(true);
  };
  const hide = () => {
    setOpen(false);
  };
  const toggle = () => {
    if (isOpen && pinnedRef.current) hide();
    else show(true);
  };

  // check-aiden-rules: allow no-unreasoned-state-sync dismisses Radix Popover and layer-stack registration when covered by a higher overlay
  React.useEffect(() => {
    if (!covered) return;
    setOpen(false);
  }, [covered, setOpen]);

  React.useEffect(() => clearTimer, [clearTimer]);

  return (
    <PopoverPrimitive.Root
      open={isOpen}
      onOpenChange={(next) => {
        if (!next) hide();
      }}
    >
      <PopoverPrimitive.Anchor asChild>
        <button
          ref={triggerRef}
          type="button"
          aria-label={`About ${topic}`}
          aria-expanded={isOpen}
          aria-describedby={isOpen ? contentId : undefined}
          data-slot="info-hint"
          data-shape="circle"
          data-state={isOpen ? "open" : "closed"}
          className={cn(
            "inline-grid size-6 shrink-0 cursor-default place-items-center rounded-pill text-tertiary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-control hover:text-primary data-[state=open]:bg-control data-[state=open]:text-primary",
            className,
          )}
          onPointerEnter={(event) => {
            if (event.pointerType === "touch" || covered) return;
            clearTimer();
            if (!isOpen) timerRef.current = setTimeout(() => show(false), OPEN_DELAY_MS);
          }}
          onPointerLeave={() => {
            clearTimer();
            if (isOpen && !pinnedRef.current && document.activeElement !== triggerRef.current) {
              timerRef.current = setTimeout(hide, CLOSE_DELAY_MS);
            }
          }}
          onFocus={() => {
            if (isRestoringFocus() || covered) return;
            if (!isOpen) show(false);
          }}
          onBlur={(event) => {
            // Pressing the hint's own text moves focus into it; that isn't leaving.
            if (!contentRef.current?.contains(event.relatedTarget)) hide();
          }}
          onClick={toggle}
          onKeyDown={(event) => {
            if (event.key !== "Enter" && event.key !== " ") return;
            // Handle the key here so a pinned hint toggles once, not on keydown and click.
            event.preventDefault();
            toggle();
          }}
        >
          <Info aria-hidden="true" className="size-3.5" />
        </button>
      </PopoverPrimitive.Anchor>
      {covered ? null : (
        <PopoverPrimitive.Portal>
          <PopoverPrimitive.Content
            ref={contentRef}
            id={contentId}
            role="tooltip"
            side={side}
            align={align}
            sideOffset={6}
            collisionPadding={8}
            data-slot="popover-content"
            // The hint explains its button; focus stays there.
            onOpenAutoFocus={(event) => event.preventDefault()}
            onCloseAutoFocus={(event) => event.preventDefault()}
            onFocus={() => {
              contentHadFocusRef.current = true;
            }}
            onBlur={(event) => {
              // A covering surface can unmount the focused hint with no related target;
              // keep the flag so close can still restore focus instead of dropping it on body.
              if (event.relatedTarget) contentHadFocusRef.current = false;
            }}
            onEscapeKeyDown={keepOpenWhileComposing()}
            onInteractOutside={(event) => {
              // The button handles its own presses.
              if (triggerRef.current?.contains(event.target as Node)) event.preventDefault();
            }}
            onKeyDown={(event) => {
              // The text holds nothing to tab to, so Tab carries on from the button.
              if (event.key === "Tab") hide();
            }}
            onPointerEnter={clearTimer}
            onPointerLeave={() => {
              if (!pinnedRef.current && document.activeElement !== triggerRef.current) {
                timerRef.current = setTimeout(hide, CLOSE_DELAY_MS);
              }
            }}
            className="info-hint-content z-(--z-toast) max-w-64 origin-[var(--radix-popover-content-transform-origin)] rounded-popover bg-popover px-3 py-2.5 text-small text-secondary shadow-popover outline-none [&_b]:font-semibold [&_b]:text-primary [&_p+p]:mt-1.5"
          >
            {children}
          </PopoverPrimitive.Content>
        </PopoverPrimitive.Portal>
      )}
    </PopoverPrimitive.Root>
  );
}
