import {
  Brush,
  Columns2,
  Folder,
  Image,
  ImagePlay,
  List,
  Search,
  Sparkles,
  SquareCheckBig,
  Type,
  X,
} from "lucide-react";
import * as React from "react";
import { Input, Text } from "../components/ui";
import { useLayer } from "../lib/layer-stack";
import { revealInList } from "../lib/reveal-in-list";
import { cn } from "../lib/ui-utils";
import type { ImageNodeType, WorkflowPosition } from "../shared/images/schema";
import { clampContextMenuPosition } from "./canvas-context-menu";

export interface QuickAddShortcut {
  key: string;
  code: string;
  label: string;
}

/** Single source of truth for Shift+<key> quick-add shortcuts across all 9 workflow node types. */
export const QUICK_ADD_NODE_SHORTCUTS: Readonly<Record<ImageNodeType, QuickAddShortcut>> = Object.freeze({
  prompt: { key: "p", code: "KeyP", label: "Shift+P" },
  "image-input": { key: "i", code: "KeyI", label: "Shift+I" },
  "generate-image": { key: "g", code: "KeyG", label: "Shift+G" },
  output: { key: "o", code: "KeyO", label: "Shift+O" },
  "llm-prompt": { key: "l", code: "KeyL", label: "Shift+L" },
  annotation: { key: "a", code: "KeyA", label: "Shift+A" },
  "prompt-list": { key: "b", code: "KeyB", label: "Shift+B" },
  "image-compare": { key: "k", code: "KeyK", label: "Shift+K" },
  group: { key: "f", code: "KeyF", label: "Shift+F" },
});

export interface QuickAddNodeEntry {
  type: ImageNodeType;
  title: string;
  description: string;
  keywords: readonly string[];
  shortcutLabel: string;
}

export const QUICK_ADD_NODE_ENTRIES: readonly QuickAddNodeEntry[] = Object.freeze([
  {
    type: "prompt",
    title: "Prompt",
    description: "Text prompt with ${variable} support",
    keywords: ["text", "description", "variable"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS.prompt.label,
  },
  {
    type: "image-input",
    title: "Image Input",
    description: "Import or drop a reference image",
    keywords: ["reference", "upload", "photo", "picture"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS["image-input"].label,
  },
  {
    type: "generate-image",
    title: "Generate Image",
    description: "Create images from prompt and references",
    keywords: ["render", "create", "model", "ai", "banana", "flux"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS["generate-image"].label,
  },
  {
    type: "output",
    title: "Output",
    description: "Gallery viewer for generated results",
    keywords: ["gallery", "result", "preview", "save"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS.output.label,
  },
  {
    type: "prompt-list",
    title: "Prompt List",
    description: "Batch fan-out of up to 16 prompts",
    keywords: ["batch", "array", "variations", "bulk", "fanout"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS["prompt-list"].label,
  },
  {
    type: "llm-prompt",
    title: "LLM Prompt",
    description: "Expand, rewrite, or describe with an LLM",
    keywords: ["ai", "expand", "rewrite", "vision", "describe", "chat"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS["llm-prompt"].label,
  },
  {
    type: "annotation",
    title: "Annotation",
    description: "Sketch callouts or paint an edit mask",
    keywords: ["draw", "sketch", "mask", "inpaint", "brush"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS.annotation.label,
  },
  {
    type: "image-compare",
    title: "A/B Compare",
    description: "Slider or side-by-side image comparison",
    keywords: ["compare", "diff", "slider", "ab", "side by side"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS["image-compare"].label,
  },
  {
    type: "group",
    title: "Group",
    description: "Organize and run a stage of nodes together",
    keywords: ["frame", "section", "stage", "folder", "container"],
    shortcutLabel: QUICK_ADD_NODE_SHORTCUTS.group.label,
  },
]);

const NODE_ICONS: Readonly<Record<ImageNodeType, React.ComponentType<{ className?: string }>>> = {
  prompt: Type,
  "image-input": Image,
  "generate-image": ImagePlay,
  output: SquareCheckBig,
  "prompt-list": List,
  "llm-prompt": Sparkles,
  annotation: Brush,
  "image-compare": Columns2,
  group: Folder,
};

/** Multi-term case-insensitive search across all 9 node types. */
export function filterQuickAddNodes(query: string): QuickAddNodeEntry[] {
  const terms = query.trim().toLowerCase().split(/\s+/u).filter(Boolean);
  if (terms.length === 0) return [...QUICK_ADD_NODE_ENTRIES];
  return QUICK_ADD_NODE_ENTRIES.filter((entry) => {
    const haystack = `${entry.title} ${entry.type} ${entry.description} ${entry.keywords.join(" ")} ${entry.shortcutLabel}`.toLowerCase();
    return terms.every((term) => haystack.includes(term));
  });
}

const NON_PANE_SELECTOR = [
  ".react-flow__node",
  ".react-flow__edge",
  ".react-flow__controls",
  ".react-flow__minimap",
  ".react-flow__panel",
  '[role="toolbar"]',
  "[data-quick-add-menu]",
  "[data-canvas-context-menu]",
  "[data-drop-node-menu]",
  "button",
  "input",
  "textarea",
  "select",
  "a",
  '[contenteditable="true"]',
].join(", ");

/** True only when a double-click landed on the empty React Flow canvas pane itself. */
export function isEmptyCanvasPaneTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.closest(NON_PANE_SELECTOR)) return false;
  return Boolean(target.closest(".react-flow__pane"));
}

export interface QuickAddMenuState {
  x: number;
  y: number;
  flowPosition: WorkflowPosition;
}

export interface QuickAddMenuProps {
  menu: QuickAddMenuState;
  paneSize: { width: number; height: number };
  onSelect(type: ImageNodeType, flowPosition: WorkflowPosition): void;
  onClose(): void;
}

export function QuickAddMenu({ menu, paneSize, onSelect, onClose }: QuickAddMenuProps) {
  const [query, setQuery] = React.useState("");
  const [activeIndex, setActiveIndex] = React.useState(0);
  const menuRef = React.useRef<HTMLDivElement>(null);
  const searchRef = React.useRef<HTMLInputElement>(null);
  const listRef = React.useRef<HTMLDivElement>(null);
  const listId = React.useId();
  const [measuredSize, setMeasuredSize] = React.useState<{ width: number; height: number }>({
    width: 288,
    height: 360,
  });

  const filtered = React.useMemo(() => filterQuickAddNodes(query), [query]);

  React.useLayoutEffect(() => {
    const el = menuRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      setMeasuredSize((prev) =>
        Math.abs(prev.width - rect.width) > 1 || Math.abs(prev.height - rect.height) > 1
          ? { width: rect.width, height: rect.height }
          : prev,
      );
    }
  }, [menu, filtered.length]);

  useLayer(true, "menu", {
    onEscape: (event) => {
      if (event.isComposing) return;
      event.preventDefault();
      onClose();
    },
  });

  React.useEffect(() => {
    searchRef.current?.focus();
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as HTMLElement | null;
      if (!target?.closest("[data-quick-add-menu]")) onClose();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
    };
  }, [onClose]);

  React.useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  React.useEffect(() => {
    if (filtered.length === 0) return;
    const list = listRef.current;
    const row = list?.querySelector<HTMLElement>('[data-highlighted=""]');
    if (row && list) revealInList(row, list);
  }, [activeIndex, filtered.length]);

  const choose = (type: ImageNodeType) => {
    onSelect(type, menu.flowPosition);
    onClose();
  };

  const onSearchKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      event.stopPropagation();
      if (filtered.length > 0) setActiveIndex((prev) => (prev + 1) % filtered.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      event.stopPropagation();
      if (filtered.length > 0) setActiveIndex((prev) => (prev - 1 + filtered.length) % filtered.length);
    } else if (event.key === "Home") {
      event.preventDefault();
      event.stopPropagation();
      if (filtered.length > 0) setActiveIndex(0);
    } else if (event.key === "End") {
      event.preventDefault();
      event.stopPropagation();
      if (filtered.length > 0) setActiveIndex(filtered.length - 1);
    } else if (event.key === "Enter") {
      const picked = filtered[activeIndex];
      if (picked) {
        event.preventDefault();
        event.stopPropagation();
        choose(picked.type);
      }
    }
  };

  const pos = clampContextMenuPosition({ x: menu.x, y: menu.y }, paneSize, measuredSize);
  const activeOptionId = filtered.length > 0 ? `${listId}-opt-${activeIndex}` : undefined;

  return (
    <div
      ref={menuRef}
      data-quick-add-menu=""
      role="dialog"
      aria-label="Quick add node"
      className="nodrag nowheel absolute z-40 w-72 rounded-popover bg-popover p-1.5 shadow-popover"
      style={{ left: pos.x, top: pos.y }}
      onContextMenu={(event) => event.preventDefault()}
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
          aria-label="Search nodes"
          aria-controls={listId}
          aria-activedescendant={activeOptionId}
          placeholder="Add node…"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={onSearchKeyDown}
        />
        {query ? (
          <button
            type="button"
            aria-label="Clear node search"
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
        aria-label="Node types"
        className="max-h-72 overflow-y-auto"
      >
        {filtered.length === 0 ? (
          <Text as="p" variant="small" color="secondary" className="px-2 py-3 text-center">
            No matching nodes
          </Text>
        ) : (
          filtered.map((entry, index) => {
            const Icon = NODE_ICONS[entry.type];
            const highlighted = index === activeIndex;
            return (
              <button
                key={entry.type}
                id={`${listId}-opt-${index}`}
                type="button"
                role="option"
                aria-selected={highlighted}
                data-highlighted={highlighted ? "" : undefined}
                className={cn(
                  "image-menu-item flex min-h-9 w-full cursor-default select-none items-center justify-between gap-2 px-2 py-1.5 text-left outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover motion-reduce:transition-none",
                  highlighted && "bg-control",
                )}
                onMouseEnter={() => setActiveIndex(index)}
                onClick={() => choose(entry.type)}
              >
                <span className="flex min-w-0 items-center gap-2">
                  <span className="inline-flex size-4 shrink-0 items-center justify-center text-secondary" aria-hidden="true">
                    <Icon className="size-3.5" />
                  </span>
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate text-regular text-primary">{entry.title}</span>
                    <span className="truncate text-mini text-secondary">{entry.description}</span>
                  </span>
                </span>
                <span
                  aria-hidden="true"
                  className="shrink-0 rounded-pill bg-well px-1.5 py-0.5 text-mini text-tertiary"
                >
                  {entry.shortcutLabel}
                </span>
              </button>
            );
          })
        )}
      </div>
    </div>
  );
}
