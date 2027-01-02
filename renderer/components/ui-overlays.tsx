import * as React from "react";
import {
  AlertDialog as AlertDialogPrimitive,
  ContextMenu as ContextMenuPrimitive,
  Dialog as DialogPrimitive,
  DropdownMenu as DropdownMenuPrimitive,
  HoverCard as HoverCardPrimitive,
  Popover as PopoverPrimitive,
  Tooltip as TooltipPrimitive,
} from "radix-ui";
import { Check } from "lucide-react";
import { dialogEnterTarget, shouldSubmitDialogOnEnter } from "../lib/dialog-enter";
import { returnFocus as restoreFocus } from "../lib/focus-return";
import { userFacingErrorMessage } from "../lib/ipc-error";
import { useLayer } from "../lib/layer-stack";
import { cn } from "../lib/ui-utils";
import { useLiveGuardAttributes } from "./live-guard";
import { Button } from "./ui-core";
import {
  DismissHoverSurfaces,
  SurfaceCovered,
  UncoveredSurface,
  focusMovedAway,
  keepOpenWhileComposing,
  menuContentClass,
  menuItemClass,
  menuItemTone,
  menuSubChevron,
  menuSubTriggerClass,
  useDismissibleHoverOpen,
  useRootLayer,
  useSurfaceCovered,
  type MenuItemColorProps,
} from "./ui-overlay-core";

export {
  DismissHoverSurfaces,
  SurfaceCovered,
  focusMovedAway,
  keepOpenWhileComposing,
  useDismissibleHoverOpen,
  useSurfaceCovered,
};

/**
 * Tooltips open after 300 ms of hover. For 400 ms after one closes the next
 * opens at once, so moving along a row of icon buttons reads each label.
 */
export function TooltipProvider(props: React.ComponentProps<typeof TooltipPrimitive.Provider>) {
  return <TooltipPrimitive.Provider delayDuration={300} skipDelayDuration={400} {...props} />;
}

export type DialogLayer = "default" | "onboarding";

type DialogProps = React.PropsWithChildren<{
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: React.ReactNode;
  description?: React.ReactNode;
  confirmLabel?: string;
  confirmDisabled?: boolean;
  /** Concise helper rendered in the footer when `confirmDisabled` is true and linked via `aria-describedby`. */
  confirmDisabledReason?: React.ReactNode;
  /** Id of the text that says why confirm is off, read with the button. */
  confirmDescribedBy?: string;
  confirmHidden?: boolean;
  cancelRef?: React.RefObject<HTMLButtonElement | null>;
  dismissDisabled?: boolean;
  cancelDisabled?: boolean;
  cancelLabel?: string;
  onCancel?: () => void | Promise<void>;
  /**
   * The cancel button runs `onCancel` without closing the dialog, for a step
   * back inside a multi-step dialog. Escape and outside clicks still close it.
   */
  cancelKeepsOpen?: boolean;
  allowCancelWhileBusy?: boolean;
  actionClassName?: string;
  busy?: boolean;
  onConfirm?: () => void | Promise<void>;
  returnFocus?: () => HTMLElement | null | false;
  /** "wide" fits a two-pane dialog with its own tab list; "full" fills the window (an image's full view). */
  size?: "large" | "wide" | "full";
  layer?: DialogLayer;
  /**
   * Run the confirm action on Enter in a single-line field, or Mod+Enter anywhere in the
   * dialog, while confirm is visible, enabled, and not busy.
   */
  submitOnEnter?: boolean;
  /** Runs before Escape dismisses the dialog; call `preventDefault()` to keep it open. */
  onEscapeKeyDown?: (event: KeyboardEvent) => void;
  /** When true (and not busy), Escape, outside clicks, and Cancel prompt to discard unsaved changes. */
  dirty?: boolean;
  /** Title for the discard confirmation alert dialog. Defaults to "Discard unsaved changes?". */
  discardTitle?: React.ReactNode;
  /** Description for the discard confirmation alert dialog. */
  discardDescription?: React.ReactNode;
  /** Label for the safe button in the discard confirmation alert dialog. Defaults to "Keep editing". */
  discardCancelLabel?: string;
  /** Label for the destructive button in the discard confirmation alert dialog. Defaults to "Discard changes". */
  discardConfirmLabel?: string;
}>;

function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  return (
    value !== null &&
    (typeof value === "object" || typeof value === "function") &&
    "then" in value &&
    typeof (value as { then?: unknown }).then === "function"
  );
}

/**
 * Guards `onConfirm` against synchronous throws and unhandled rejections, tracks
 * in-flight async work when the caller doesn't pass `busy`, and optionally closes
 * after an async confirmation resolves.
 */
function useConfirmGuard({
  open,
  busy,
  onConfirm,
  onOpenChange,
  closeAfterConfirm,
}: {
  open: boolean;
  busy?: boolean;
  onConfirm?: () => void | Promise<void>;
  onOpenChange: (open: boolean) => void;
  closeAfterConfirm: boolean;
}) {
  const [pending, setPending] = React.useState(false);
  const [confirmError, setConfirmError] = React.useState<string | null>(null);
  const [prevOpen, setPrevOpen] = React.useState(open);
  const mountedRef = React.useRef(true);
  const pendingRef = React.useRef(false);
  const runIdRef = React.useRef(0);

  if (prevOpen !== open) {
    setPrevOpen(open);
    if (!open) {
      setPending(false);
      setConfirmError(null);
    }
  }

  React.useEffect(() => {
    if (!open) {
      runIdRef.current += 1;
      pendingRef.current = false;
    }
  }, [open]);

  React.useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      runIdRef.current += 1;
      pendingRef.current = false;
    };
  }, []);

  const effectiveBusy = Boolean(busy || pending);

  const runConfirm = () => {
    if (effectiveBusy || pendingRef.current) return;
    setConfirmError(null);
    if (!onConfirm) {
      if (closeAfterConfirm) onOpenChange(false);
      return;
    }
    const runId = ++runIdRef.current;
    let result: void | Promise<void>;
    try {
      result = onConfirm();
    } catch (error) {
      setConfirmError(userFacingErrorMessage(error, "Something went wrong. Try again."));
      return;
    }
    if (isPromiseLike(result)) {
      pendingRef.current = true;
      setPending(true);
      void Promise.resolve(result).then(
        () => {
          if (!mountedRef.current || runIdRef.current !== runId) return;
          pendingRef.current = false;
          setPending(false);
          if (closeAfterConfirm) onOpenChange(false);
        },
        (error: unknown) => {
          if (!mountedRef.current || runIdRef.current !== runId) return;
          pendingRef.current = false;
          setPending(false);
          setConfirmError(userFacingErrorMessage(error, "Something went wrong. Try again."));
        },
      );
      return;
    }
    if (closeAfterConfirm) onOpenChange(false);
  };

  return { effectiveBusy, confirmError, runConfirm };
}

/** What had focus when a dialog opened, so closing can return there. */
function useOpener(open: boolean): React.RefObject<HTMLElement | null> {
  const openerRef = React.useRef<HTMLElement | null>(null);
  React.useLayoutEffect(() => {
    if (!open) return;
    const active = document.activeElement;
    openerRef.current = active instanceof HTMLElement && active !== document.body ? active : null;
  }, [open]);
  return openerRef;
}

function dialogCloseAutoFocus(
  openerRef: React.RefObject<HTMLElement | null>,
  returnFocus?: DialogProps["returnFocus"],
): (event: Event) => void {
  return (event) => {
    const opener = openerRef.current;
    openerRef.current = null;
    const target = returnFocus?.();
    if (target === false) {
      event.preventDefault();
      return;
    }
    if (restoreFocus([target, opener])) event.preventDefault();
  };
}

export function Dialog({
  open,
  onOpenChange,
  title,
  description,
  confirmLabel = "Done",
  confirmDisabled,
  confirmDisabledReason,
  confirmDescribedBy,
  confirmHidden,
  cancelRef,
  dismissDisabled,
  cancelDisabled,
  cancelLabel,
  onCancel,
  cancelKeepsOpen = false,
  allowCancelWhileBusy,
  actionClassName,
  busy,
  onConfirm,
  returnFocus,
  size,
  layer = "default",
  submitOnEnter = false,
  onEscapeKeyDown,
  dirty = false,
  discardTitle = "Discard unsaved changes?",
  discardDescription = "You have unsaved changes that will be lost if you close this dialog.",
  discardCancelLabel = "Keep editing",
  discardConfirmLabel = "Discard changes",
  children,
}: DialogProps) {
  const liveGuard = useLiveGuardAttributes();
  const disabledReasonId = React.useId();
  const [confirmDiscardOpen, setConfirmDiscardOpen] = React.useState(false);
  const [prevOpenForDiscard, setPrevOpenForDiscard] = React.useState(open);
  if (prevOpenForDiscard !== open) {
    setPrevOpenForDiscard(open);
    if (!open && confirmDiscardOpen) {
      setConfirmDiscardOpen(false);
    }
  }
  const { effectiveBusy, confirmError, runConfirm } = useConfirmGuard({
    open,
    busy,
    onConfirm,
    onOpenChange,
    closeAfterConfirm: false,
  });
  const dismissBlocked = Boolean(
    dismissDisabled || cancelDisabled || (effectiveBusy && !allowCancelWhileBusy),
  );
  const shouldGuardDiscard = Boolean(dirty) && !dismissBlocked && !effectiveBusy;
  const discardDialogOpen = open && shouldGuardDiscard && confirmDiscardOpen;
  const showDisabledReason = Boolean(!confirmHidden && confirmDisabled && confirmDisabledReason);
  const mergedConfirmDescribedBy =
    [confirmDescribedBy, showDisabledReason ? disabledReasonId : undefined]
      .filter(Boolean)
      .join(" ") || undefined;
  useLayer(open, "modal");
  const openerRef = useOpener(open);
  const cancelButton = (
    <Button
      ref={cancelRef}
      variant="filled"
      className={actionClassName}
      disabled={dismissBlocked}
      onClick={() => {
        if (!cancelKeepsOpen && shouldGuardDiscard) {
          setConfirmDiscardOpen(true);
          return;
        }
        void onCancel?.();
      }}
    >
      {cancelLabel ?? (confirmHidden ? "Close" : "Cancel")}
    </Button>
  );

  return (
    <>
      <DialogPrimitive.Root
        open={open}
        onOpenChange={(nextOpen) => {
          if (nextOpen) {
            onOpenChange(true);
            return;
          }
          if (dismissBlocked) return;
          if (shouldGuardDiscard) {
            setConfirmDiscardOpen(true);
            return;
          }
          onOpenChange(false);
        }}
      >
        <DialogPrimitive.Portal>
          <DialogPrimitive.Overlay
            data-slot="dialog-overlay"
            className={cn(
              "fixed inset-0 bg-transparent",
              layer === "onboarding" ? "z-[70]" : "z-50",
            )}
          />
          <DialogPrimitive.Content
            {...liveGuard}
            data-slot="dialog-content"
            aria-busy={effectiveBusy || undefined}
            onCloseAutoFocus={dialogCloseAutoFocus(openerRef, returnFocus)}
            onEscapeKeyDown={keepOpenWhileComposing((event) => {
              if (discardDialogOpen) {
                event.preventDefault();
                return;
              }
              onEscapeKeyDown?.(event);
              if (dismissBlocked) {
                event.preventDefault();
                return;
              }
              if (!event.defaultPrevented && shouldGuardDiscard) {
                event.preventDefault();
                setConfirmDiscardOpen(true);
              }
            })}
            onPointerDownOutside={(event) => {
              if (discardDialogOpen) {
                event.preventDefault();
                return;
              }
              if (dismissBlocked) {
                event.preventDefault();
                return;
              }
              if (shouldGuardDiscard) {
                event.preventDefault();
                setConfirmDiscardOpen(true);
              }
            }}
            onKeyDown={
              submitOnEnter
                ? (event) => {
                    if (confirmHidden || confirmDisabled || effectiveBusy || !onConfirm) return;
                    const target = event.target;
                    // React events bubble through portals; ignore keys from nested popovers or dialogs.
                    if (!(target instanceof Element) || !event.currentTarget.contains(target))
                      return;
                    const key = {
                      key: event.key,
                      metaKey: event.metaKey,
                      ctrlKey: event.ctrlKey,
                      shiftKey: event.shiftKey,
                      altKey: event.altKey,
                      isComposing: event.nativeEvent.isComposing,
                      defaultPrevented: event.defaultPrevented,
                    };
                    if (!shouldSubmitDialogOnEnter(key, dialogEnterTarget(target))) return;
                    event.preventDefault();
                    runConfirm();
                  }
                : undefined
            }
            className={cn(
              "fixed left-1/2 top-1/2 flex max-h-[85vh] w-[min(92vw,440px)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-dialog bg-popover px-6 py-5 outline-none",
              layer === "onboarding" ? "z-[70] shadow-onboarding" : "z-50 shadow-modal",
              size === "large" && "w-[min(92vw,680px)]",
              size === "wide" && "w-[min(92vw,860px)]",
              size === "full" && "h-[94vh] max-h-[94vh] w-[96vw]",
            )}
          >
            <UncoveredSurface>
              <DialogPrimitive.Title className="shrink-0 text-heading2 font-semibold">
                {title}
              </DialogPrimitive.Title>
              {description ? (
                <DialogPrimitive.Description asChild>
                  <div className="mt-1.5 shrink-0 text-regular text-secondary">{description}</div>
                </DialogPrimitive.Description>
              ) : null}
              <div
                className={cn("mt-4 min-h-0 overflow-y-auto px-0.5", size === "full" && "flex-1")}
              >
                {children}
              </div>
              {confirmError ? (
                <p role="alert" className="mt-3 shrink-0 text-small text-status-red">
                  {confirmError}
                </p>
              ) : null}
              <div className="mt-5 flex shrink-0 items-center justify-end gap-3">
                {showDisabledReason ? (
                  <span id={disabledReasonId} className="mr-auto min-w-0 text-small text-secondary">
                    {confirmDisabledReason}
                  </span>
                ) : null}
                <div className="flex shrink-0 items-center gap-2">
                  {cancelKeepsOpen || shouldGuardDiscard ? (
                    cancelButton
                  ) : (
                    <DialogPrimitive.Close asChild>{cancelButton}</DialogPrimitive.Close>
                  )}
                  {confirmHidden ? null : (
                    <Button
                      variant="accent"
                      className={actionClassName}
                      disabled={confirmDisabled || effectiveBusy}
                      aria-describedby={mergedConfirmDescribedBy}
                      onClick={runConfirm}
                    >
                      {confirmLabel}
                    </Button>
                  )}
                </div>
              </div>
            </UncoveredSurface>
          </DialogPrimitive.Content>
        </DialogPrimitive.Portal>
      </DialogPrimitive.Root>
      <AlertDialog
        open={discardDialogOpen}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) setConfirmDiscardOpen(false);
        }}
        layer={layer}
        title={discardTitle}
        description={discardDescription}
        cancelLabel={discardCancelLabel}
        confirmLabel={discardConfirmLabel}
        confirmVariant="destructive"
        onConfirm={() => {
          setConfirmDiscardOpen(false);
          void onCancel?.();
          onOpenChange(false);
        }}
      />
    </>
  );
}

export function AlertDialog({
  open,
  onOpenChange,
  title,
  description,
  cancelLabel = "Cancel",
  confirmLabel = "Confirm",
  confirmVariant,
  busy = false,
  keepOpenOnConfirm = false,
  returnFocus,
  onConfirm,
  layer = "default",
  children,
}: Omit<
  DialogProps,
  | "size"
  | "confirmDisabled"
  | "confirmDisabledReason"
  | "confirmHidden"
  | "cancelRef"
  | "dismissDisabled"
  | "cancelDisabled"
  | "busy"
  | "description"
> & {
  description?: React.ReactNode;
  confirmVariant?: "destructive";
  busy?: boolean;
  keepOpenOnConfirm?: boolean;
}) {
  const liveGuard = useLiveGuardAttributes();
  const { effectiveBusy, confirmError, runConfirm } = useConfirmGuard({
    open,
    busy,
    onConfirm,
    onOpenChange,
    closeAfterConfirm: !keepOpenOnConfirm,
  });
  useLayer(open, "modal");
  const openerRef = useOpener(open);
  return (
    <AlertDialogPrimitive.Root
      open={open}
      onOpenChange={(nextOpen) => {
        if (!effectiveBusy) onOpenChange(nextOpen);
      }}
    >
      <AlertDialogPrimitive.Portal>
        <AlertDialogPrimitive.Overlay
          data-slot="dialog-overlay"
          className={cn("fixed inset-0 bg-transparent", layer === "onboarding" ? "z-[70]" : "z-50")}
        />
        <AlertDialogPrimitive.Content
          {...liveGuard}
          data-slot="dialog-content"
          aria-busy={effectiveBusy}
          onCloseAutoFocus={dialogCloseAutoFocus(openerRef, returnFocus)}
          onEscapeKeyDown={keepOpenWhileComposing(
            (event) => effectiveBusy && event.preventDefault(),
          )}
          className={cn(
            "fixed left-1/2 top-1/2 w-[min(92vw,420px)] -translate-x-1/2 -translate-y-1/2 rounded-dialog bg-popover px-6 py-5 outline-none",
            layer === "onboarding" ? "z-[70] shadow-onboarding" : "z-50 shadow-modal",
          )}
        >
          <UncoveredSurface>
            <AlertDialogPrimitive.Title className="text-heading2 font-semibold">
              {title}
            </AlertDialogPrimitive.Title>
            {description ? (
              <AlertDialogPrimitive.Description asChild>
                <div className="mt-2 text-regular text-secondary">{description}</div>
              </AlertDialogPrimitive.Description>
            ) : null}
            {children ? (
              <div className="mt-3 max-h-[46vh] min-h-0 overflow-y-auto text-small text-primary">
                {children}
              </div>
            ) : null}
            {confirmError ? (
              <p role="alert" className="mt-3 text-small text-status-red">
                {confirmError}
              </p>
            ) : null}
            <div className="mt-5 flex justify-end gap-2">
              <AlertDialogPrimitive.Cancel asChild>
                <Button variant="filled" disabled={effectiveBusy}>
                  {cancelLabel}
                </Button>
              </AlertDialogPrimitive.Cancel>
              <Button
                variant={confirmVariant === "destructive" ? "destructive" : "accent"}
                disabled={effectiveBusy}
                onClick={runConfirm}
              >
                {confirmLabel}
              </Button>
            </div>
          </UncoveredSurface>
        </AlertDialogPrimitive.Content>
      </AlertDialogPrimitive.Portal>
    </AlertDialogPrimitive.Root>
  );
}

export function DropdownMenu(props: React.ComponentProps<typeof DropdownMenuPrimitive.Root>) {
  return <DropdownMenuPrimitive.Root {...props} {...useRootLayer(props, "menu")} />;
}
export const DropdownMenuTrigger = DropdownMenuPrimitive.Trigger;

export function DropdownMenuContent({
  className,
  sideOffset = 6,
  onCloseAutoFocus,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof DropdownMenuPrimitive.Content>) {
  const liveGuard = useLiveGuardAttributes(props);
  return (
    <DropdownMenuPrimitive.Portal>
      <DropdownMenuPrimitive.Content
        ref={ref}
        data-slot="popover-content"
        sideOffset={sideOffset}
        className={cn(
          menuContentClass,
          "origin-[var(--radix-dropdown-menu-content-transform-origin)]",
          className,
        )}
        {...props}
        {...liveGuard}
        onCloseAutoFocus={(event) => {
          onCloseAutoFocus?.(event);
          // This runs once the menu has unmounted (after its exit animation),
          // so focus that was in the menu has fallen back to the body or the
          // app's focus root. Focus anywhere else was moved there by the chosen
          // item: a dialog, a field, or a card that took focus as it opened (the
          // design app's scaffold card). Sending it back to the menu button
          // would pull it out from under the person, and their next Enter would
          // press the button.
          if (!event.defaultPrevented && focusMovedAway(event)) event.preventDefault();
        }}
      />
    </DropdownMenuPrimitive.Portal>
  );
}
export const DropdownMenuLabel = ({
  className,
  ...props
}: React.ComponentPropsWithoutRef<typeof DropdownMenuPrimitive.Label>) => (
  <DropdownMenuPrimitive.Label
    className={cn("px-2 py-1.5 text-small-strong text-tertiary", className)}
    {...props}
  />
);
export const DropdownMenuSeparator = ({
  className,
  ...props
}: React.ComponentPropsWithoutRef<typeof DropdownMenuPrimitive.Separator>) => (
  <DropdownMenuPrimitive.Separator className={cn("my-1 h-px bg-separator", className)} {...props} />
);
export function DropdownMenuItem({
  className,
  icon: _icon,
  color,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof DropdownMenuPrimitive.Item> & MenuItemColorProps) {
  return <DropdownMenuPrimitive.Item ref={ref} {...menuItemTone(color, className)} {...props} />;
}

export const DropdownMenuSub = DropdownMenuPrimitive.Sub;
export function DropdownMenuSubTrigger({
  className,
  icon: _icon,
  children,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof DropdownMenuPrimitive.SubTrigger> & { icon?: string }) {
  return (
    <DropdownMenuPrimitive.SubTrigger
      ref={ref}
      className={cn(menuSubTriggerClass, className)}
      {...props}
    >
      {children}
      {menuSubChevron}
    </DropdownMenuPrimitive.SubTrigger>
  );
}
export function DropdownMenuSubContent({
  className,
  sideOffset = 4,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof DropdownMenuPrimitive.SubContent>) {
  const liveGuard = useLiveGuardAttributes(props);
  return (
    <DropdownMenuPrimitive.Portal>
      <DropdownMenuPrimitive.SubContent
        ref={ref}
        data-slot="popover-content"
        sideOffset={sideOffset}
        className={cn(
          menuContentClass,
          "origin-[var(--radix-dropdown-menu-content-transform-origin)]",
          className,
        )}
        {...props}
        {...liveGuard}
      />
    </DropdownMenuPrimitive.Portal>
  );
}
export function DropdownMenuCheckboxItem({
  className,
  children,
  sublabel,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof DropdownMenuPrimitive.CheckboxItem> & { sublabel?: string }) {
  return (
    <DropdownMenuPrimitive.CheckboxItem
      ref={ref}
      className={cn(menuItemClass, "group pl-7", className)}
      {...props}
    >
      <span className="absolute left-2">
        <DropdownMenuPrimitive.ItemIndicator>
          <Check className="size-3.5" />
        </DropdownMenuPrimitive.ItemIndicator>
      </span>
      <span className="flex min-w-0 flex-col">
        <span>{children}</span>
        {sublabel ? <span className="max-w-72 text-small text-tertiary">{sublabel}</span> : null}
      </span>
    </DropdownMenuPrimitive.CheckboxItem>
  );
}
export const DropdownMenuRadioGroup = DropdownMenuPrimitive.RadioGroup;
/** Single-choice menu row; the check mark and `aria-checked` carry selection. */
export function DropdownMenuRadioItem({
  className,
  children,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof DropdownMenuPrimitive.RadioItem>) {
  return (
    <DropdownMenuPrimitive.RadioItem
      ref={ref}
      className={cn(menuItemClass, "group pl-7", className)}
      {...props}
    >
      <span className="absolute left-2">
        <DropdownMenuPrimitive.ItemIndicator>
          <Check className="size-3.5" />
        </DropdownMenuPrimitive.ItemIndicator>
      </span>
      {children}
    </DropdownMenuPrimitive.RadioItem>
  );
}

export function Popover(props: React.ComponentProps<typeof PopoverPrimitive.Root>) {
  return <PopoverPrimitive.Root {...props} {...useRootLayer(props, "popover")} />;
}
export const PopoverTrigger = PopoverPrimitive.Trigger;
export const PopoverAnchor = PopoverPrimitive.Anchor;
export function PopoverContent({
  className,
  sideOffset = 6,
  onCloseAutoFocus,
  onEscapeKeyDown,
  children,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof PopoverPrimitive.Content>) {
  const liveGuard = useLiveGuardAttributes(props);
  return (
    <PopoverPrimitive.Portal>
      <PopoverPrimitive.Content
        ref={ref}
        data-slot="popover-content"
        sideOffset={sideOffset}
        className={cn(
          menuContentClass,
          "origin-[var(--radix-popover-content-transform-origin)]",
          className,
        )}
        {...props}
        {...liveGuard}
        onCloseAutoFocus={(event) => {
          onCloseAutoFocus?.(event);
          if (!event.defaultPrevented && focusMovedAway(event)) event.preventDefault();
        }}
        onEscapeKeyDown={keepOpenWhileComposing(onEscapeKeyDown)}
      >
        <UncoveredSurface>{children}</UncoveredSurface>
      </PopoverPrimitive.Content>
    </PopoverPrimitive.Portal>
  );
}

export function HoverCard({
  open,
  defaultOpen,
  onOpenChange,
  ...props
}: React.ComponentProps<typeof HoverCardPrimitive.Root>) {
  const [shown, change] = useDismissibleHoverOpen({ open, defaultOpen, onOpenChange });
  return <HoverCardPrimitive.Root {...props} open={shown} onOpenChange={change} />;
}
export const HoverCardTrigger = HoverCardPrimitive.Trigger;
export function HoverCardContent({
  className,
  sideOffset = 8,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof HoverCardPrimitive.Content>) {
  const liveGuard = useLiveGuardAttributes(props);
  if (useSurfaceCovered()) return null;
  return (
    <HoverCardPrimitive.Portal>
      <HoverCardPrimitive.Content
        ref={ref}
        data-slot="popover-content"
        sideOffset={sideOffset}
        className={cn(
          "z-[60] w-64 rounded-popover bg-popover p-3 text-primary shadow-popover outline-none",
          "origin-[var(--radix-hover-card-content-transform-origin)]",
          className,
        )}
        {...props}
        {...liveGuard}
      />
    </HoverCardPrimitive.Portal>
  );
}

export function ContextMenu(props: React.ComponentProps<typeof ContextMenuPrimitive.Root>) {
  // A context menu opens only from its trigger, so it has no `open` prop to control.
  const { onOpenChange } = useRootLayer(props, "menu");
  return <ContextMenuPrimitive.Root {...props} onOpenChange={onOpenChange} />;
}
export const ContextMenuTrigger = ContextMenuPrimitive.Trigger;
export function ContextMenuContent({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof ContextMenuPrimitive.Content>) {
  const liveGuard = useLiveGuardAttributes(props);
  return (
    <ContextMenuPrimitive.Portal>
      <ContextMenuPrimitive.Content
        ref={ref}
        data-slot="popover-content"
        className={cn(
          menuContentClass,
          "origin-[var(--radix-context-menu-content-transform-origin)]",
          className,
        )}
        {...props}
        {...liveGuard}
      />
    </ContextMenuPrimitive.Portal>
  );
}
export const ContextMenuSeparator = ({
  className,
  ...props
}: React.ComponentPropsWithoutRef<typeof ContextMenuPrimitive.Separator>) => (
  <ContextMenuPrimitive.Separator className={cn("my-1 h-px bg-separator", className)} {...props} />
);
export function ContextMenuItem({
  className,
  icon: _icon,
  color,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof ContextMenuPrimitive.Item> & MenuItemColorProps) {
  return <ContextMenuPrimitive.Item ref={ref} {...menuItemTone(color, className)} {...props} />;
}
export const ContextMenuSub = ContextMenuPrimitive.Sub;
export function ContextMenuSubTrigger({
  className,
  icon: _icon,
  children,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof ContextMenuPrimitive.SubTrigger> & { icon?: string }) {
  return (
    <ContextMenuPrimitive.SubTrigger
      ref={ref}
      className={cn(menuSubTriggerClass, className)}
      {...props}
    >
      {children}
      {menuSubChevron}
    </ContextMenuPrimitive.SubTrigger>
  );
}
export function ContextMenuSubContent({
  className,
  sideOffset = 4,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof ContextMenuPrimitive.SubContent>) {
  const liveGuard = useLiveGuardAttributes(props);
  return (
    <ContextMenuPrimitive.Portal>
      <ContextMenuPrimitive.SubContent
        ref={ref}
        data-slot="popover-content"
        sideOffset={sideOffset}
        className={cn(
          menuContentClass,
          "origin-[var(--radix-context-menu-content-transform-origin)]",
          className,
        )}
        {...props}
        {...liveGuard}
      />
    </ContextMenuPrimitive.Portal>
  );
}
