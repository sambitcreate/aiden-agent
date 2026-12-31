import * as React from "react";
import { Search, X } from "lucide-react";
import { cn } from "../lib/ui-utils";

/** A list earns a search field once it holds more rows than this. */
export const LIST_SEARCH_THRESHOLD = 8;

export interface ListSearchFieldProps {
  noun: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  /** Override the accessible input name (defaults to `Search ${noun}`). */
  ariaLabel?: string;
  /** Stretch across the full container width instead of the compact 192px header width. */
  fullWidth?: boolean;
  /** Show a quiet clear button when `value` is non-empty. */
  clearable?: boolean;
  /** Override the accessible clear button name (defaults to `Clear ${noun} search`). */
  clearLabel?: string;
  className?: string;
  inputRef?: React.Ref<HTMLInputElement>;
  inputRole?: React.AriaRole;
  ariaControls?: string;
  ariaExpanded?: boolean;
  ariaActiveDescendant?: string;
  ariaAutocomplete?: React.AriaAttributes["aria-autocomplete"];
  onKeyDown?: React.KeyboardEventHandler<HTMLInputElement>;
}

/** The filled, borderless search field that sits in a list or dialog header. */
export function ListSearchField({
  noun,
  value,
  onChange,
  placeholder = "Search",
  ariaLabel,
  fullWidth = false,
  clearable = false,
  clearLabel,
  className,
  inputRef,
  inputRole,
  ariaControls,
  ariaExpanded,
  ariaActiveDescendant,
  ariaAutocomplete,
  onKeyDown,
}: ListSearchFieldProps) {
  const localInputRef = React.useRef<HTMLInputElement>(null);
  const setInputRef = React.useCallback(
    (node: HTMLInputElement | null) => {
      localInputRef.current = node;
      if (typeof inputRef === "function") {
        const cleanup = inputRef(node);
        if (typeof cleanup === "function") {
          return () => {
            localInputRef.current = null;
            cleanup();
          };
        }
        return undefined;
      }
      if (inputRef) {
        inputRef.current = node;
      }
      return undefined;
    },
    [inputRef],
  );

  return (
    <label
      className={cn(
        "flex min-h-8 items-center gap-2 rounded-control bg-input px-2.5 py-1 transition-colors duration-(--motion-duration) ease-standard focus-within:bg-control",
        fullWidth
          ? "w-full"
          : "w-48 @max-[540px]:order-last @max-[540px]:w-full max-[640px]:order-last max-[640px]:w-full",
        className,
      )}
    >
      <Search aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
      <input
        ref={setInputRef}
        type="search"
        role={inputRole}
        aria-label={ariaLabel ?? `Search ${noun}`}
        aria-controls={ariaControls}
        aria-expanded={ariaExpanded}
        aria-activedescendant={ariaActiveDescendant}
        aria-autocomplete={ariaAutocomplete}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={onKeyDown}
        placeholder={placeholder}
        className={cn(
          "h-full min-w-0 flex-1 bg-transparent text-regular text-primary outline-none placeholder:text-secondary",
          clearable && "[&::-webkit-search-cancel-button]:hidden",
        )}
      />
      {clearable && value.length > 0 ? (
        <button
          type="button"
          data-shape="circle"
          aria-label={clearLabel ?? `Clear ${noun} search`}
          onClick={() => {
            onChange("");
            localInputRef.current?.focus();
          }}
          className="inline-grid size-5 shrink-0 cursor-default place-items-center rounded-pill text-tertiary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-control-hover hover:text-primary"
        >
          <X aria-hidden="true" className="size-3.5" />
        </button>
      ) : null}
    </label>
  );
}
