// Find a frame (⌘F on the design canvas, S192): the Find button at the start
// of the "Canvas view" toolbar and its popover, a combobox over a listbox of
// every page's frames. Choosing one hands it to the canvas, which shows its
// page, fits it and selects it.

import { Search } from "lucide-react";
import * as React from "react";
import { MatchText } from "../components/match-text";
import { Button, Popover, PopoverContent, PopoverTrigger } from "../components/ui";
import { useOptionalShortcutBinding } from "../lib/command-system";
import { revealInList } from "../lib/reveal-in-list";
import { cn } from "../lib/ui-utils";
import { resultCountMessage, useDebouncedAnnouncement } from "../lib/use-debounced-announcement";
import { ariaKeyShortcut, prettyAccelerator } from "../shared/keybindings";
import type { DesignCanvas } from "../shared/design-canvas/schema";
import { frameSearchItems, searchFrames } from "./frame-search";

export function DesignFindButton({
  open,
  focusRequest,
  onOpenChange,
  doc,
  pageId,
  onShow,
  onClosed,
}: {
  open: boolean;
  /** Focuses the field and selects its text whenever it changes while open (S204). */
  focusRequest: number;
  onOpenChange(open: boolean): void;
  doc: DesignCanvas;
  pageId: string;
  onShow(frameId: string): void;
  /** After Esc or a choice: the canvas takes focus back. An outside click leaves focus where it went. */
  onClosed(): void;
}) {
  const binding = useOptionalShortcutBinding("designCanvas.find");
  const label = "Find a frame";
  const field = React.useRef<HTMLInputElement | null>(null);
  const closing = React.useRef<"escape" | "choice" | null>(null);
  // Held here, not in the popover's content, which unmounts on close: opening
  // again shows the last search, selected, so typing replaces it (S300).
  const [query, setQuery] = React.useState("");
  const focusField = React.useCallback(() => {
    const input = field.current;
    if (!input) return;
    input.focus({ preventScroll: true });
    input.select();
  }, []);
  React.useEffect(() => {
    if (open) focusField();
  }, [open, focusRequest, focusField]);

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <Button
          iconOnly
          variant="bar"
          size="small"
          aria-label={label}
          aria-keyshortcuts={ariaKeyShortcut(binding)}
          title={binding ? `${label} (${prettyAccelerator(binding)})` : label}
        >
          <Search aria-hidden />
        </Button>
      </PopoverTrigger>
      <PopoverContent
        aria-label={label}
        align="end"
        className="w-80 p-0"
        // Portalled to body: ⌘F in here is still the canvas's (S202), and Copy as image leaves it out.
        data-command-scope="designCanvas"
        data-design-find=""
        data-design-chrome=""
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          focusField();
        }}
        onEscapeKeyDown={() => {
          closing.current = "escape";
        }}
        onCloseAutoFocus={(event) => {
          // Radix would focus the Find button; Esc and a choice go back to the canvas instead.
          event.preventDefault();
          const reason = closing.current;
          closing.current = null;
          if (reason) onClosed();
        }}
      >
        <FindList
          doc={doc}
          pageId={pageId}
          fieldRef={field}
          query={query}
          onQueryChange={setQuery}
          onChoose={(frameId) => {
            closing.current = "choice";
            onShow(frameId);
            onOpenChange(false);
          }}
        />
      </PopoverContent>
    </Popover>
  );
}

const LIST_ID = "design-find-frames";
const optionId = (index: number) => `${LIST_ID}-option-${index}`;

function FindList({
  doc,
  pageId,
  fieldRef,
  query,
  onQueryChange,
  onChoose,
}: {
  doc: DesignCanvas;
  pageId: string;
  fieldRef: React.RefObject<HTMLInputElement | null>;
  query: string;
  onQueryChange(query: string): void;
  onChoose(frameId: string): void;
}) {
  const [activeIndex, setActiveIndex] = React.useState(0);
  const items = React.useMemo(() => frameSearchItems(doc, pageId), [doc, pageId]);
  const results = React.useMemo(() => searchFrames(items, query), [items, query]);
  const count = results.length;
  const active = Math.min(activeIndex, Math.max(0, count - 1));
  const listRef = React.useRef<HTMLDivElement | null>(null);
  const [announcement] = useDebouncedAnnouncement(resultCountMessage(count, query), 400);

  React.useEffect(() => {
    const row = count > 0 ? document.getElementById(optionId(active)) : null;
    if (row) revealInList(row, listRef.current);
  }, [active, count]);

  const onKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    const last = count - 1;
    const move = (index: number) => {
      event.preventDefault();
      setActiveIndex(Math.max(0, Math.min(last, index)));
    };
    if (event.key === "ArrowDown") move(active + 1);
    else if (event.key === "ArrowUp") move(active - 1);
    else if (event.key === "Home") move(0);
    else if (event.key === "End") move(last);
    else if (event.key === "Enter") {
      event.preventDefault();
      const chosen = results[active];
      if (chosen) onChoose(chosen.item.frameId);
    }
  };

  return (
    <div className="flex flex-col">
      <div className="p-2">
        <label className="flex h-8 items-center gap-2 rounded-control border border-field bg-input px-2.5 focus-within:bg-control">
          <Search aria-hidden className="size-4 shrink-0 text-tertiary" />
          <input
            ref={fieldRef}
            role="combobox"
            aria-label="Find a frame"
            aria-expanded="true"
            aria-controls={LIST_ID}
            aria-autocomplete="list"
            aria-activedescendant={count > 0 ? optionId(active) : undefined}
            value={query}
            onChange={(event) => {
              onQueryChange(event.target.value);
              setActiveIndex(0);
            }}
            onKeyDown={onKeyDown}
            placeholder="Title, route or file"
            spellCheck={false}
            autoComplete="off"
            className="h-full min-w-0 flex-1 bg-transparent text-regular text-primary outline-none placeholder:text-tertiary"
          />
        </label>
      </div>
      <div
        ref={listRef}
        id={LIST_ID}
        role="listbox"
        aria-label="Frames"
        className="max-h-[min(20rem,48vh)] overflow-y-auto overscroll-contain px-1 pb-1"
      >
        {count === 0 ? (
          <div className="min-h-9 px-2.5 py-2 text-small text-secondary">
            {items.length === 0 ? "There are no frames yet." : "No frames match."}
          </div>
        ) : (
          results.map(({ item, ranges }, index) => {
            const selected = index === active;
            return (
              <div
                key={item.frameId}
                id={optionId(index)}
                role="option"
                aria-selected={selected}
                onPointerMove={() => setActiveIndex(index)}
                // Keeps focus in the field.
                onPointerDown={(event) => event.preventDefault()}
                onClick={() => onChoose(item.frameId)}
                className={cn(
                  "flex min-h-9 cursor-default flex-col justify-center rounded-menu px-2.5 py-1 transition-colors duration-100 motion-reduce:transition-none",
                  selected ? "bg-control" : "hover:bg-list-hover",
                )}
              >
                <span className="truncate text-regular text-primary">
                  <MatchText text={item.title} ranges={ranges} />
                </span>
                <span className="truncate text-small text-tertiary"> {item.detail}</span>
              </div>
            );
          })
        )}
      </div>
      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        {announcement}
      </div>
    </div>
  );
}
