import * as React from "react";
import { Info, X } from "lucide-react";
import { cn } from "../lib/ui-utils";
import { Button } from "./ui-core";
import { Popover, PopoverContent, PopoverTrigger } from "./ui-overlays";

export type ComposerBannerSurface = "attached" | "detached";
export type ComposerBannerTone = "neutral" | "info" | "warning" | "error" | "success";
export type ComposerBannerGroup = "environment" | "status" | "attention";

export const ComposerBannerSurfaceContext = React.createContext<ComposerBannerSurface>("attached");
export const ComposerBannerGroupContext = React.createContext<ComposerBannerGroup | undefined>(
  undefined,
);

const TONE_SURFACE_CLASS: Record<ComposerBannerTone, string> = {
  neutral: "bg-well text-primary",
  info: "bg-status-accent-surface text-primary",
  warning: "bg-status-warning-surface text-primary",
  error: "bg-status-red-surface text-primary",
  success: "bg-status-green-surface text-primary",
};

const TONE_ICON_CLASS: Record<ComposerBannerTone, string> = {
  neutral: "text-secondary",
  info: "text-status-accent",
  warning: "text-status-warning",
  error: "text-status-red",
  success: "text-status-green",
};

export interface ComposerBannerProps extends React.HTMLAttributes<HTMLDivElement> {
  surface?: ComposerBannerSurface;
  tone?: ComposerBannerTone;
  /** Default ARIA role derived from tone when omitted (`alert` for error/warning, `status` otherwise). */
  role?: "alert" | "status" | "group" | "region";
}

/**
 * Composable notice surface rendered above a chat composer.
 *
 * Supports `attached` (edge-to-edge joined via CSS `:has()` rules inside a
 * `ComposerBannerStack`) and `detached` (standalone card in floating/modal
 * layouts) visual modes, container-query action wrapping at `<560px`, and
 * reduced-motion-safe entry animation.
 */
export function ComposerBanner({
  surface,
  tone = "neutral",
  role,
  className,
  children,
  ...props
}: ComposerBannerProps) {
  const inheritedSurface = React.useContext(ComposerBannerSurfaceContext);
  const group = React.useContext(ComposerBannerGroupContext);
  const resolvedSurface = surface ?? inheritedSurface;
  const resolvedRole = role ?? (tone === "error" || tone === "warning" ? "alert" : "status");

  return (
    <div
      data-composer-banner=""
      data-surface={resolvedSurface}
      data-tone={tone}
      data-banner-group={group}
      role={resolvedRole}
      className={cn(
        "composer-banner @container flex min-w-0 flex-wrap items-start gap-x-2.5 gap-y-2 px-3 py-2.5 text-small",
        resolvedSurface === "detached" && "rounded-card shadow-control",
        TONE_SURFACE_CLASS[tone],
        className,
      )}
      {...props}
    >
      {children}
    </div>
  );
}

export function ComposerBannerIcon({
  tone = "neutral",
  className,
  children,
  ...props
}: React.HTMLAttributes<HTMLSpanElement> & {
  tone?: ComposerBannerTone;
}) {
  return (
    <span
      aria-hidden="true"
      data-composer-banner-icon=""
      className={cn(
        "mt-0.5 flex size-4 shrink-0 items-center justify-center [&_svg]:size-4",
        TONE_ICON_CLASS[tone],
        className,
      )}
      {...props}
    >
      {children}
    </span>
  );
}

export function ComposerBannerContent({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div data-composer-banner-content="" className={cn("min-w-0 flex-1", className)} {...props} />
  );
}

export function ComposerBannerTitle({
  className,
  ...props
}: React.HTMLAttributes<HTMLParagraphElement>) {
  return (
    <p
      data-composer-banner-title=""
      className={cn("text-small-strong font-medium text-primary", className)}
      {...props}
    />
  );
}

export interface ComposerBannerNoticeTextProps extends React.HTMLAttributes<HTMLSpanElement> {
  /** Full details shown in the overflow popover; defaults to `children`. */
  details?: React.ReactNode;
  /** Accessible label for the overflow details trigger button. */
  detailsLabel?: string;
  /** Keep text on one line and expose a details popover when truncated (default: true). */
  singleLine?: boolean;
}

/**
 * Notice text that truncates cleanly on narrow viewports and automatically
 * exposes a hover/focus details popover whenever single-line text overflows.
 */
export function ComposerBannerNoticeText({
  details,
  detailsLabel = "View full notice details",
  singleLine = true,
  className,
  children,
  ...props
}: ComposerBannerNoticeTextProps) {
  const textRef = React.useRef<HTMLSpanElement>(null);
  const [overflowing, setOverflowing] = React.useState(false);
  const [hoverOpen, setHoverOpen] = React.useState(false);
  const [focusOpen, setFocusOpen] = React.useState(false);
  const [clickOpen, setClickOpen] = React.useState(false);

  const measure = React.useCallback(() => {
    const el = textRef.current;
    if (!el || !singleLine) {
      setOverflowing(false);
      return;
    }
    setOverflowing(el.scrollWidth > el.clientWidth);
  }, [singleLine]);

  React.useLayoutEffect(() => {
    measure();
    const el = textRef.current;
    if (!el || !singleLine || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [measure, singleLine, children]);

  const showDetailsTrigger = Boolean(details) || overflowing;
  const open = showDetailsTrigger && (hoverOpen || focusOpen || clickOpen);

  return (
    <div
      data-composer-banner-notice-text=""
      data-truncated={overflowing ? "true" : undefined}
      className="flex min-w-0 items-center gap-1"
    >
      <span
        ref={textRef}
        className={cn(
          "min-w-0 flex-1 text-small text-secondary",
          singleLine ? "block truncate" : "break-words",
          className,
        )}
        {...props}
      >
        {children}
      </span>
      {showDetailsTrigger ? (
        <Popover
          open={open}
          onOpenChange={(next) => {
            if (!next) {
              setHoverOpen(false);
              setFocusOpen(false);
              setClickOpen(false);
            } else {
              setClickOpen(true);
            }
          }}
        >
          <PopoverTrigger asChild>
            <button
              type="button"
              data-composer-banner-overflow-trigger=""
              aria-label={detailsLabel}
              onMouseEnter={() => setHoverOpen(true)}
              onMouseLeave={() => setHoverOpen(false)}
              onFocus={() => setFocusOpen(true)}
              onBlur={() => setFocusOpen(false)}
              onClick={() => setClickOpen((prev) => !prev)}
              className="inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-tertiary transition-colors hover:bg-control hover:text-primary"
            >
              <Info className="size-3.5" aria-hidden="true" />
            </button>
          </PopoverTrigger>
          <PopoverContent
            align="end"
            side="top"
            data-composer-banner-overflow-details=""
            onOpenAutoFocus={(event) => event.preventDefault()}
            onCloseAutoFocus={(event) => event.preventDefault()}
            onMouseEnter={() => setHoverOpen(true)}
            onMouseLeave={() => setHoverOpen(false)}
            className="max-w-80 p-3 text-small text-primary [overflow-wrap:anywhere]"
          >
            {details ?? children}
          </PopoverContent>
        </Popover>
      ) : null}
    </div>
  );
}

/**
 * Action button row that sits inline on desktop widths and automatically wraps
 * below banner content when the banner container drops below 560px.
 */
export function ComposerBannerActions({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-composer-banner-actions=""
      className={cn(
        "ml-auto flex shrink-0 flex-wrap items-center justify-end gap-1.5 @max-[560px]:ml-0 @max-[560px]:basis-full @max-[560px]:justify-end",
        className,
      )}
      {...props}
    />
  );
}

export function ComposerBannerDismiss({
  label = "Dismiss",
  onClick,
  disabled,
  className,
}: {
  label?: string;
  onClick(): void;
  disabled?: boolean;
  className?: string;
}) {
  return (
    <Button
      variant="transparent"
      size="small"
      iconOnly
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      className={cn("shrink-0", className)}
    >
      <X className="size-3.5" aria-hidden="true" />
    </Button>
  );
}
