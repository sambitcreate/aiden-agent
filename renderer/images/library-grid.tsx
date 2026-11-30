import { Check } from "lucide-react";
import * as React from "react";
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuTrigger, Text } from "../components/ui";
import type { GalleryItem } from "../shared/images/ipc-types";
import { openContextMenuFromKeyboard } from "../lib/keyboard-context-menu";
import { galleryEntryKeys, imageCountLabel } from "./gallery-core";
import { gridMove, tileLabel, type GridKey, type LibraryDaySection } from "./library-core";
import { dispatchSendImageToChat } from "./viewer/use-image-actions";

const GRID_KEYS = new Set<string>(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"]);

export interface LibraryTileActions {
  open(index: number): void;
  saveAs(item: GalleryItem): void;
  copy(item: GalleryItem): void;
  reveal(item: GalleryItem): void;
  openWorkflow(item: GalleryItem): void;
  canOpenWorkflow(item: GalleryItem): boolean;
  sendToChat?(item: GalleryItem): void;
  deleteImage?(item: GalleryItem): void;
  revealLabel: string;
}

/**
 * The thumbnail of this image, wherever the current filters and sort put it, or null when it is
 * not shown. Matches by unique entry key first, falling back to `assetId`.
 */
export const libraryTileFor = (grid: HTMLElement | null, keyOrAssetId: string) => {
  const tiles = Array.from(grid?.querySelectorAll<HTMLButtonElement>("[data-library-index]") ?? []);
  return (
    tiles.find((tile) => tile.dataset.libraryEntry === keyOrAssetId) ??
    tiles.find((tile) => tile.dataset.libraryAsset === keyOrAssetId) ??
    null
  );
};

/**
 * The library's day sections of thumbnails. The grid is one Tab stop: the arrow keys, Home
 * and End move between thumbnails across sections, ↩ or Space opens one in the viewer, and
 * right-click (or ⇧F10) opens its menu.
 */
export function LibraryGrid({
  sections,
  count,
  focusIndex,
  onFocusIndexChange,
  actions,
  gridRef,
  selectMode = false,
  selectedKeys,
  onToggleSelect,
}: {
  sections: readonly LibraryDaySection[];
  count: number;
  focusIndex: number;
  onFocusIndexChange(index: number): void;
  actions: LibraryTileActions;
  gridRef: React.RefObject<HTMLDivElement | null>;
  selectMode?: boolean;
  selectedKeys?: ReadonlySet<string>;
  onToggleSelect?: (index: number, entryKey: string, shiftKey: boolean) => void;
}) {
  const headingPrefix = React.useId();
  const [menuItem, setMenuItem] = React.useState<GalleryItem | null>(null);
  const items = React.useMemo(() => sections.flatMap((section) => section.entries.map((entry) => entry.item)), [sections]);
  const entryKeys = React.useMemo(() => galleryEntryKeys(items), [items]);
  const active = Math.min(Math.max(focusIndex, 0), Math.max(count - 1, 0));

  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    // Shift+F10 and the Menu key open the focused thumbnail's menu (macOS sends no contextmenu for them).
    openContextMenuFromKeyboard(event);
    if (event.defaultPrevented) return;
    if (!GRID_KEYS.has(event.key) || event.metaKey || event.ctrlKey || event.altKey) return;
    const from = (event.target as HTMLElement).closest<HTMLElement>("[data-library-index]");
    if (!from) return;
    event.preventDefault();
    const tiles = Array.from(gridRef.current?.querySelectorAll<HTMLElement>("[data-library-index]") ?? []);
    const rects = tiles.map((tile) => {
      const box = tile.getBoundingClientRect();
      return { left: box.left, top: box.top, width: box.width, height: box.height };
    });
    const next = gridMove(rects, Number(from.dataset.libraryIndex), event.key as GridKey);
    if (next < 0) return;
    onFocusIndexChange(next);
    tiles[next]?.focus();
  };

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          ref={gridRef}
          className="flex flex-col gap-5"
          onKeyDown={onKeyDown}
          onContextMenu={(event) => {
            const tile = (event.target as HTMLElement).closest<HTMLElement>("[data-library-index]");
            const item = tile ? items[Number(tile.dataset.libraryIndex)] : undefined;
            // Only a thumbnail has a menu; preventing the event keeps it closed elsewhere.
            if (!item) {
              event.preventDefault();
              return;
            }
            setMenuItem(item);
          }}
        >
          {sections.map((section) => (
            <section key={section.key} aria-labelledby={`${headingPrefix}-${section.key}`} className="flex flex-col gap-2">
              <header className="flex items-baseline gap-2">
                <Text as="h3" id={`${headingPrefix}-${section.key}`} variant="small-strong" color="secondary">{section.label}</Text>
                <Text variant="small" color="tertiary">{imageCountLabel(section.entries.length)}</Text>
              </header>
              <ul className="image-library-grid">
                {section.entries.map(({ item, index }) => {
                  const entryKey = entryKeys[index] ?? `${item.assetId}:${index}`;
                  const isSelected = Boolean(selectMode && selectedKeys?.has(entryKey));
                  return (
                    <li key={entryKey}>
                      <button
                        type="button"
                        className="image-thumb"
                        data-library-index={index}
                        data-library-entry={entryKey}
                        data-library-asset={item.assetId}
                        data-selected={isSelected ? "true" : undefined}
                        aria-pressed={selectMode ? isSelected : undefined}
                        tabIndex={index === active ? 0 : -1}
                        aria-label={tileLabel(item, index, count)}
                        onFocus={() => {
                          if (index !== focusIndex) onFocusIndexChange(index);
                        }}
                        onClick={(event) => {
                          if (selectMode && onToggleSelect) {
                            onToggleSelect(index, entryKey, event.shiftKey);
                          } else {
                            actions.open(index);
                          }
                        }}
                      >
                        {item.thumbUrl ? (
                          <img src={item.thumbUrl} alt="" loading="lazy" decoding="async" draggable={false} />
                        ) : (
                          <div className="image-gallery-placeholder" aria-hidden="true" />
                        )}
                        {selectMode ? (
                          <span className="image-select-check" data-checked={isSelected ? "true" : "false"} aria-hidden="true">
                            {isSelected ? <Check className="size-3.5" /> : null}
                          </span>
                        ) : null}
                      </button>
                    </li>
                  );
                })}
              </ul>
            </section>
          ))}
        </div>
      </ContextMenuTrigger>
      <ContextMenuContent>
        {menuItem ? (
          <>
            <ContextMenuItem onSelect={() => actions.saveAs(menuItem)}>Save…</ContextMenuItem>
            <ContextMenuItem onSelect={() => actions.copy(menuItem)}>Copy Image</ContextMenuItem>
            <ContextMenuItem onSelect={() => actions.reveal(menuItem)}>{actions.revealLabel}</ContextMenuItem>
            <ContextMenuSeparator />
            <ContextMenuItem disabled={!actions.canOpenWorkflow(menuItem)} onSelect={() => actions.openWorkflow(menuItem)}>
              Open Workflow
            </ContextMenuItem>
            <ContextMenuItem
              onSelect={() => {
                if (actions.sendToChat) actions.sendToChat(menuItem);
                else dispatchSendImageToChat(menuItem.assetId);
              }}
            >
              Send to Chat
            </ContextMenuItem>
            {actions.deleteImage ? (
              <>
                <ContextMenuSeparator />
                <ContextMenuItem color="status-red" onSelect={() => actions.deleteImage!(menuItem)}>
                  Delete Image
                </ContextMenuItem>
              </>
            ) : null}
          </>
        ) : null}
      </ContextMenuContent>
    </ContextMenu>
  );
}
