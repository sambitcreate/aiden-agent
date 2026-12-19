import * as React from "react";
import { Popover as PopoverPrimitive } from "radix-ui";
import { Check, Copy, FileText, Quote, X } from "lucide-react";
import {
  quotePreviewLine,
  quoteSourceDetail,
  quoteSourceLabel,
  type TextQuote,
} from "../lib/text-quote";
import { cn } from "../lib/ui-utils";
import { returnFocus } from "../lib/focus-return";
import { Badge, Button, Text } from "./ui-core";
import { Popover, PopoverContent } from "./ui-overlays";
import { toast } from "./ui-toast";

export interface QuoteChipProps {
  quote: TextQuote;
  mode?: "composer" | "transcript";
  disabled?: boolean;
  onRemove?: (quoteId: string) => void;
}

export function QuoteChip({
  quote,
  mode = "composer",
  disabled = false,
  onRemove,
}: QuoteChipProps) {
  const [open, setOpen] = React.useState(false);
  const [copied, setCopied] = React.useState(false);

  const copyTimerRef = React.useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const triggerRef = React.useRef<HTMLButtonElement | null>(null);
  const contentRef = React.useRef<HTMLDivElement | null>(null);

  const contentId = React.useId();
  const titleId = React.useId();

  React.useEffect(() => {
    return () => {
      if (copyTimerRef.current !== undefined) clearTimeout(copyTimerRef.current);
    };
  }, []);

  const closePopover = React.useCallback((restoreTriggerFocus = false) => {
    const closingSurface = contentRef.current;
    setOpen(false);
    if (restoreTriggerFocus) {
      returnFocus([triggerRef.current], { closing: closingSurface, preventScroll: true });
    }
  }, []);

  const handleCopyQuote = React.useCallback(async () => {
    try {
      await navigator.clipboard.writeText(quote.text);
      setCopied(true);
      if (copyTimerRef.current !== undefined) clearTimeout(copyTimerRef.current);
      copyTimerRef.current = setTimeout(() => setCopied(false), 1500);
    } catch {
      toast.error("Couldn't copy quoted text.");
    }
  }, [quote.text]);

  const sourceLabel = quoteSourceLabel(quote.source);
  const sourceDetail = quoteSourceDetail(quote.source);
  const preview = quotePreviewLine(quote.text);
  const isFile = quote.source.kind === "file";
  const canRemove = mode === "composer" && Boolean(onRemove);
  const SourceIcon = isFile ? FileText : Quote;

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (!next) closePopover(false);
        else setOpen(true);
      }}
    >
      <PopoverPrimitive.Anchor asChild>
        <li
          data-quote-chip={quote.id}
          data-quote-ignore="true"
          className={cn(
            "inline-flex min-w-0 max-w-full items-center rounded-control border-0 text-primary transition-colors duration-(--motion-duration) ease-standard",
            mode === "composer" && "composer-context-chip-enter max-w-[340px]",
            mode === "transcript" && "max-w-[320px]",
            open ? "bg-list-selection" : "bg-control hover:bg-control-hover",
            canRemove && "pr-0.5",
          )}
        >
          <button
            ref={triggerRef}
            type="button"
            data-quote-chip-trigger={quote.id}
            aria-expanded={open}
            aria-controls={open ? contentId : undefined}
            aria-label={`Inspect quote from ${sourceLabel}: ${preview}`}
            title={sourceDetail}
            onClick={() => setOpen((current) => !current)}
            className={cn(
              "inline-flex min-w-0 flex-1 cursor-default items-center gap-2 rounded-control border-0 bg-transparent py-1.5 pl-2.5 text-left outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring",
              canRemove ? "pr-1" : "pr-2.5",
            )}
          >
            <SourceIcon
              aria-hidden="true"
              className={cn("size-3.5 shrink-0", isFile ? "text-tertiary" : "text-accent-text")}
            />
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="truncate text-mini leading-tight text-tertiary">{sourceLabel}</span>
              <span className="truncate text-small leading-snug text-primary">{preview}</span>
            </span>
          </button>
          {canRemove ? (
            <button
              type="button"
              disabled={disabled}
              data-quote-chip-remove={quote.id}
              aria-label={`Remove quote from ${sourceLabel}`}
              title="Remove quote"
              onClick={() => {
                closePopover(false);
                onRemove?.(quote.id);
              }}
              className="grid size-8 shrink-0 cursor-default place-items-center rounded-control border-0 bg-transparent text-tertiary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover hover:text-primary active:bg-list-selection focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring disabled:pointer-events-none disabled:opacity-45"
            >
              <X aria-hidden="true" className="size-3.5" />
            </button>
          ) : null}
        </li>
      </PopoverPrimitive.Anchor>
      <PopoverContent
        ref={contentRef}
        id={contentId}
        aria-labelledby={titleId}
        side="top"
        align={mode === "transcript" ? "end" : "start"}
        sideOffset={8}
        collisionPadding={8}
        data-quote-popover={quote.id}
        data-quote-ignore="true"
        onCloseAutoFocus={(event) => {
          event.preventDefault();
        }}
        onEscapeKeyDown={() => {
          closePopover(true);
        }}
        onInteractOutside={(event) => {
          if (triggerRef.current?.contains(event.target as Node)) {
            event.preventDefault();
          }
        }}
        className="max-h-[min(70vh,420px)] w-[min(92vw,360px)] overflow-y-auto rounded-popover border-0 bg-popover p-3 text-primary shadow-popover outline-none"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <SourceIcon
              aria-hidden="true"
              className={cn("size-3.5 shrink-0", isFile ? "text-tertiary" : "text-accent-text")}
            />
            <Text id={titleId} variant="small-strong" truncate title={sourceDetail}>
              {sourceDetail}
            </Text>
            {quote.truncated ? (
              <Badge color="gray" className="h-4 shrink-0 px-1.5 text-mini">
                Truncated
              </Badge>
            ) : null}
          </div>
          <Button
            variant="transparent"
            size="small"
            iconOnly
            aria-label={copied ? "Copied quoted text" : "Copy quoted text"}
            title={copied ? "Copied" : "Copy quote"}
            onClick={() => void handleCopyQuote()}
            className="size-7 shrink-0 text-tertiary hover:text-primary"
          >
            {copied ? (
              <Check aria-hidden="true" className="size-3.5 text-status-green" />
            ) : (
              <Copy aria-hidden="true" className="size-3.5" />
            )}
          </Button>
        </div>
        <blockquote className="mt-2.5 max-h-64 overflow-y-auto whitespace-pre-wrap break-words rounded-menu bg-well px-2.5 py-2 text-small leading-relaxed text-primary select-text">
          {quote.text}
        </blockquote>
      </PopoverContent>
    </Popover>
  );
}

export interface QuoteChipsProps {
  quotes: readonly TextQuote[];
  mode?: "composer" | "transcript";
  disabled?: boolean;
  onRemove?: (quoteId: string) => void;
}

export function QuoteChips({
  quotes,
  mode = "composer",
  disabled = false,
  onRemove,
}: QuoteChipsProps) {
  if (quotes.length === 0) return null;
  return (
    <div className={cn(mode === "composer" && "mb-1.5 px-1.5")} data-quote-ignore="true">
      <ul
        aria-label={mode === "composer" ? "Quoted excerpts" : "Included quotes"}
        className={cn("flex flex-wrap gap-1.5", mode === "transcript" && "justify-end")}
      >
        {quotes.map((quote) => (
          <QuoteChip
            key={quote.id}
            quote={quote}
            mode={mode}
            disabled={disabled}
            onRemove={onRemove}
          />
        ))}
      </ul>
    </div>
  );
}
