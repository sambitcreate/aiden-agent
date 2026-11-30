import { Check, ChevronDown, Search, X } from "lucide-react";
import * as React from "react";
import {
  Button,
  Input,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Text,
  keepOpenWhileComposing,
} from "../components/ui";
import { ImageModelLogo } from "../components/image-model-logo";
import { revealInList } from "../lib/reveal-in-list";
import { cn } from "../lib/ui-utils";
import type { ImageModelOption } from "../shared/images/port";
import type { ImageModelRef } from "../shared/images/schema";

const keyOf = (provider: string, model: string) => `${provider}\u0000${model}`;

export function referenceCapabilityLabel(option: Pick<ImageModelOption, "acceptsReferences" | "maxReferences">): string | null {
  if (!option.acceptsReferences) return null;
  if (option.maxReferences === undefined) return "Refs";
  return option.maxReferences === 1 ? "1 ref" : `Up to ${option.maxReferences} refs`;
}

export function filterModelOptions(models: readonly ImageModelOption[], query: string): ImageModelOption[] {
  const terms = query.trim().toLowerCase().split(/\s+/u).filter(Boolean);
  if (terms.length === 0) return [...models];
  return models.filter((option) => {
    const haystack = `${option.label} ${option.model} ${option.providerLabel} ${option.provider}`.toLowerCase();
    return terms.every((term) => haystack.includes(term));
  });
}

function OptionLogo({ option }: { option: ImageModelOption }) {
  return (
    <ImageModelLogo
      maker={option.maker}
      providerId={option.provider}
      modelId={option.model}
      label={option.label}
      className="size-3.5 shrink-0 text-secondary"
    />
  );
}

export function ModelPicker({
  value,
  models,
  onChange,
  onOpenSettings,
}: {
  value?: ImageModelRef;
  models: readonly ImageModelOption[];
  onChange(model: ImageModelRef): void;
  /** Opens Settings → Image Generation from the empty state. */
  onOpenSettings?: () => void;
}) {
  const [open, setOpen] = React.useState(false);
  const [query, setQuery] = React.useState("");
  const [activeIndex, setActiveIndex] = React.useState(0);
  const searchRef = React.useRef<HTMLInputElement>(null);
  const listRef = React.useRef<HTMLDivElement>(null);
  const listId = React.useId();

  const filtered = React.useMemo(() => filterModelOptions(models, query), [models, query]);
  const groups = React.useMemo(() => {
    const grouped = new Map<string, { option: ImageModelOption; flatIndex: number }[]>();
    filtered.forEach((option, flatIndex) => {
      const list = grouped.get(option.providerLabel);
      if (list) list.push({ option, flatIndex });
      else grouped.set(option.providerLabel, [{ option, flatIndex }]);
    });
    return grouped;
  }, [filtered]);

  React.useEffect(() => {
    if (!open) {
      setQuery("");
      setActiveIndex(0);
    }
  }, [open]);

  React.useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  React.useEffect(() => {
    if (!open || filtered.length === 0) return;
    const list = listRef.current;
    const row = list?.querySelector<HTMLElement>('[data-highlighted=""]');
    if (row && list) revealInList(row, list);
  }, [open, activeIndex, filtered.length]);

  if (models.length === 0) {
    return (
      <div className="flex flex-col items-start gap-1.5">
        <Text variant="small" color="secondary">
          Add an image key in Settings → Image Generation.
        </Text>
        {onOpenSettings ? (
          <Button size="small" variant="muted" className="nodrag" onClick={onOpenSettings}>
            Open Image Generation
          </Button>
        ) : null}
      </div>
    );
  }

  const current = value ? models.find((option) => option.provider === value.provider && option.model === value.id) : undefined;
  const selectedKey = current ? keyOf(current.provider, current.model) : "";
  const selectedLabel = current?.label ?? (value ? `${value.id} (unavailable)` : "Choose a Model");
  const currentRefCue = current ? referenceCapabilityLabel(current) : null;

  const choose = (option: ImageModelOption) => {
    onChange({ provider: option.provider, id: option.model });
    setOpen(false);
  };

  const onSearchKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (filtered.length > 0) setActiveIndex((prev) => (prev + 1) % filtered.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      if (filtered.length > 0) setActiveIndex((prev) => (prev - 1 + filtered.length) % filtered.length);
    } else if (event.key === "Enter") {
      const picked = filtered[activeIndex];
      if (picked) {
        event.preventDefault();
        choose(picked);
      }
    } else if (event.key === "Escape" && query) {
      event.preventDefault();
      event.stopPropagation();
      setQuery("");
    }
  };

  const activeOptionId = filtered.length > 0 ? `${listId}-opt-${activeIndex}` : undefined;

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          size="small"
          variant="muted"
          className="nodrag max-w-full justify-start"
          aria-label={`Image model: ${selectedLabel}`}
          aria-haspopup="listbox"
          aria-expanded={open}
        >
          {current ? <OptionLogo option={current} /> : null}
          <span className="min-w-0 flex-1 truncate">{selectedLabel}</span>
          {currentRefCue ? (
            <span className="shrink-0 rounded-pill bg-control px-1.5 py-0.5 text-mini text-secondary">
              {currentRefCue}
            </span>
          ) : null}
          <ChevronDown aria-hidden="true" className="size-3 shrink-0 text-tertiary" />
        </Button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="nodrag nowheel w-80 p-1.5"
        onEscapeKeyDown={keepOpenWhileComposing()}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          searchRef.current?.focus();
        }}
      >
        <div className="relative mb-1.5">
          <Search
            aria-hidden="true"
            className="pointer-events-none absolute left-2 top-1/2 size-3.5 -translate-y-1/2 text-tertiary"
          />
          <Input
            ref={searchRef}
            type="search"
            className="image-search-input h-7 pl-7 pr-7 text-small"
            aria-label="Search image models"
            aria-controls={listId}
            aria-activedescendant={activeOptionId}
            placeholder="Search models…"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={onSearchKeyDown}
          />
          {query ? (
            <button
              type="button"
              aria-label="Clear model search"
              className="image-menu-item absolute right-1 top-1/2 inline-flex size-5 -translate-y-1/2 items-center justify-center text-tertiary transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover hover:text-primary motion-reduce:transition-none"
              onClick={() => {
                setQuery("");
                searchRef.current?.focus();
              }}
            >
              <X aria-hidden="true" className="size-3" />
            </button>
          ) : null}
        </div>
        <div
          ref={listRef}
          id={listId}
          role="listbox"
          aria-label="Image models"
          className="max-h-72 overflow-y-auto"
        >
          {filtered.length === 0 ? (
            <Text as="p" variant="small" color="secondary" className="px-2 py-3 text-center">
              No matching models
            </Text>
          ) : (
            [...groups].map(([providerLabel, entries]) => (
              <div key={providerLabel} role="group" aria-label={providerLabel}>
                <div className="px-2 py-1 text-mini font-medium text-tertiary">{providerLabel}</div>
                {entries.map(({ option, flatIndex }) => {
                  const optionKey = keyOf(option.provider, option.model);
                  const isSelected = optionKey === selectedKey;
                  const isHighlighted = flatIndex === activeIndex;
                  const refCue = referenceCapabilityLabel(option);
                  return (
                    <button
                      key={optionKey}
                      id={`${listId}-opt-${flatIndex}`}
                      type="button"
                      role="option"
                      aria-selected={isSelected}
                      data-highlighted={isHighlighted ? "" : undefined}
                      className={cn(
                        "image-menu-item flex min-h-7 w-full cursor-default select-none items-center gap-2 px-2 py-1 text-left text-regular text-primary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover motion-reduce:transition-none",
                        isHighlighted ? "bg-control" : isSelected && "bg-list-selection",
                      )}
                      onMouseEnter={() => setActiveIndex(flatIndex)}
                      onClick={() => choose(option)}
                    >
                      <span className="flex size-3.5 shrink-0 items-center justify-center">
                        {isSelected ? <Check aria-hidden="true" className="size-3.5" /> : null}
                      </span>
                      <OptionLogo option={option} />
                      <span className="min-w-0 flex-1 truncate">{option.label}</span>
                      {refCue ? (
                        <span className="shrink-0 rounded-pill bg-well px-1.5 py-0.5 text-mini text-tertiary">
                          {refCue}
                        </span>
                      ) : null}
                    </button>
                  );
                })}
              </div>
            ))
          )}
        </div>
      </PopoverContent>
    </Popover>
  );
}
