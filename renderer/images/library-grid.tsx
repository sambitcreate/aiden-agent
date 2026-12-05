import * as React from "react";
import {
  Button,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  Text,
} from "../components/ui";
import type { GalleryItem } from "../shared/images/ipc-types";
import { openContextMenuFromKeyboard } from "../lib/keyboard-context-menu";
import { imageCountLabel } from "./gallery-core";
import { tileLabel, type GridKey, type LibraryDaySection } from "./library-core";
import { ResilientImage } from "./resilient-image";

const GRID_KEYS = new Set<string>([
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "Home",
  "End",
]);
const LIBRARY_PAGE_SIZE = 80;
const numberFormat = new Intl.NumberFormat();

export interface LibraryTileActions {
  open(index: number): void;
  saveAs(item: GalleryItem): void;
  copy(item: GalleryItem): void;
  reveal(item: GalleryItem): void;
  openWorkflow(item: GalleryItem): void;
  canOpenWorkflow(item: GalleryItem): boolean;
  revealLabel: string;
}

/** The thumbnail of this image, wherever the current filters and sort put it, or null when it is not shown. */
export const libraryTileFor = (grid: HTMLElement | null, assetId: string) =>
  Array.from(grid?.querySelectorAll<HTMLButtonElement>("[data-library-asset]") ?? []).find(
    (tile) => tile.dataset.libraryAsset === assetId,
  ) ?? null;

/** Reads the active CSS grid's column count in O(1) without measuring every tile. */
function gridColumnCount(list: HTMLElement | null): number {
  if (!list) return 1;
  const template =
    typeof getComputedStyle === "function" ? getComputedStyle(list).gridTemplateColumns.trim() : "";
  if (template && template !== "none") {
    const tracks = template.split(/\s+/u).filter(Boolean).length;
    if (tracks > 0) return tracks;
  }
  if (list.clientWidth > 0) return Math.max(1, Math.floor((list.clientWidth + 6) / (132 + 6)));
  return 1;
}

/**
 * Computes the next tile index for arrow/Home/End navigation across day sections in O(1)
 * DOM work (zero `getBoundingClientRect()` calls per keypress).
 */
function moveAcrossSections(
  sections: readonly LibraryDaySection[],
  visibleCount: number,
  from: number,
  key: GridKey,
  columns: number,
): number {
  if (visibleCount <= 0) return -1;
  const current = Math.min(Math.max(from, 0), visibleCount - 1);
  if (key === "Home") return 0;
  if (key === "End") return visibleCount - 1;
  if (key === "ArrowLeft") return Math.max(0, current - 1);
  if (key === "ArrowRight") return Math.min(visibleCount - 1, current + 1);

  const cols = Math.max(1, columns);
  const sectionIndex = sections.findIndex((section) => {
    const first = section.entries[0]?.index;
    const last = section.entries[section.entries.length - 1]?.index;
    return first !== undefined && last !== undefined && current >= first && current <= last;
  });
  if (sectionIndex < 0) return current;

  const section = sections[sectionIndex]!;
  const start = section.entries[0]!.index;
  const local = current - start;
  const row = Math.floor(local / cols);
  const col = local % cols;

  if (key === "ArrowDown") {
    const nextRowStart = (row + 1) * cols;
    if (nextRowStart < section.entries.length) {
      return start + Math.min(section.entries.length - 1, nextRowStart + col);
    }
    const nextSection = sections[sectionIndex + 1];
    if (!nextSection || nextSection.entries.length === 0) return current;
    return nextSection.entries[Math.min(nextSection.entries.length - 1, col)]!.index;
  }

  if (row > 0) {
    return start + (row - 1) * cols + col;
  }
  const prevSection = sections[sectionIndex - 1];
  if (!prevSection || prevSection.entries.length === 0) return current;
  const prevLastRowStart = Math.floor((prevSection.entries.length - 1) / cols) * cols;
  return prevSection.entries[Math.min(prevSection.entries.length - 1, prevLastRowStart + col)]!
    .index;
}

interface VisibleLibrarySection extends LibraryDaySection {
  totalCount: number;
}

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
}: {
  sections: readonly LibraryDaySection[];
  count: number;
  focusIndex: number;
  onFocusIndexChange(index: number): void;
  actions: LibraryTileActions;
  gridRef: React.RefObject<HTMLDivElement | null>;
}) {
  const headingPrefix = React.useId();
  const [menuItem, setMenuItem] = React.useState<GalleryItem | null>(null);
  const listSignature = React.useMemo(() => {
    const firstId = sections[0]?.entries[0]?.item.assetId ?? "";
    const lastSection = sections[sections.length - 1];
    const lastId = lastSection?.entries[lastSection.entries.length - 1]?.item.assetId ?? "";
    const sectionShape = sections
      .map((section) => `${section.key}:${section.entries.length}`)
      .join(",");
    return `${count}|${firstId}|${lastId}|${sectionShape}`;
  }, [sections, count]);
  const [paging, setPaging] = React.useState<{ signature: string; limit: number }>({
    signature: listSignature,
    limit: LIBRARY_PAGE_SIZE,
  });
  const pageLimit = paging.signature === listSignature ? paging.limit : LIBRARY_PAGE_SIZE;
  const effectiveLimit = Math.max(pageLimit, focusIndex + 1);

  const items = React.useMemo(
    () => sections.flatMap((section) => section.entries.map((entry) => entry.item)),
    [sections],
  );
  const { visibleSections, visibleCount } = React.useMemo(() => {
    if (count <= effectiveLimit) {
      return {
        visibleSections: sections.map<VisibleLibrarySection>((section) => ({
          ...section,
          totalCount: section.entries.length,
        })),
        visibleCount: count,
      };
    }
    const sliced: VisibleLibrarySection[] = [];
    let budget = effectiveLimit;
    for (const section of sections) {
      if (budget <= 0) break;
      if (section.entries.length <= budget) {
        sliced.push({ ...section, totalCount: section.entries.length });
        budget -= section.entries.length;
      } else {
        sliced.push({
          ...section,
          entries: section.entries.slice(0, budget),
          totalCount: section.entries.length,
        });
        budget = 0;
      }
    }
    return { visibleSections: sliced, visibleCount: effectiveLimit };
  }, [sections, count, effectiveLimit]);

  const active = Math.min(Math.max(focusIndex, 0), Math.max(visibleCount - 1, 0));
  const remaining = Math.max(0, count - visibleCount);

  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    // Shift+F10 and the Menu key open the focused thumbnail's menu (macOS sends no contextmenu for them).
    openContextMenuFromKeyboard(event);
    if (event.defaultPrevented) return;
    if (!GRID_KEYS.has(event.key) || event.metaKey || event.ctrlKey || event.altKey) return;
    const from = (event.target as HTMLElement).closest<HTMLElement>("[data-library-index]");
    if (!from) return;
    event.preventDefault();
    const cols =
      event.key === "ArrowUp" || event.key === "ArrowDown"
        ? gridColumnCount(from.closest("ul"))
        : 1;
    const next = moveAcrossSections(
      visibleSections,
      visibleCount,
      Number(from.dataset.libraryIndex),
      event.key as GridKey,
      cols,
    );
    if (next < 0) return;
    onFocusIndexChange(next);
    gridRef.current?.querySelector<HTMLElement>(`[data-library-index="${next}"]`)?.focus();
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
          {visibleSections.map((section) => (
            <section
              key={section.key}
              aria-labelledby={`${headingPrefix}-${section.key}`}
              className="flex flex-col gap-2"
            >
              <header className="flex items-baseline gap-2">
                <Text
                  as="h3"
                  id={`${headingPrefix}-${section.key}`}
                  variant="small-strong"
                  color="secondary"
                >
                  {section.label}
                </Text>
                <Text variant="small" color="tertiary" className="tabular-nums">
                  {imageCountLabel(section.totalCount)}
                </Text>
              </header>
              <ul className="image-library-grid">
                {section.entries.map(({ item, index }) => (
                  <li key={item.assetId}>
                    <button
                      type="button"
                      className="image-thumb"
                      data-library-index={index}
                      data-library-asset={item.assetId}
                      tabIndex={index === active ? 0 : -1}
                      aria-label={tileLabel(item, index, count)}
                      onFocus={() => {
                        if (index !== focusIndex) onFocusIndexChange(index);
                      }}
                      onClick={() => actions.open(index)}
                    >
                      {item.thumbUrl ? (
                        <ResilientImage
                          src={item.thumbUrl}
                          alt=""
                          loading="lazy"
                          decoding="async"
                          draggable={false}
                        />
                      ) : null}
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          ))}
          {remaining > 0 ? (
            <div className="flex justify-center pt-1">
              <Button
                size="small"
                variant="muted"
                className="tabular-nums"
                onClick={() =>
                  setPaging({
                    signature: listSignature,
                    limit: Math.max(pageLimit, effectiveLimit) + LIBRARY_PAGE_SIZE,
                  })
                }
              >
                {`Show ${numberFormat.format(Math.min(LIBRARY_PAGE_SIZE, remaining))} more (${numberFormat.format(remaining)} remaining)`}
              </Button>
            </div>
          ) : null}
        </div>
      </ContextMenuTrigger>
      <ContextMenuContent>
        {menuItem ? (
          <>
            <ContextMenuItem onSelect={() => actions.saveAs(menuItem)}>Save…</ContextMenuItem>
            <ContextMenuItem onSelect={() => actions.copy(menuItem)}>Copy Image</ContextMenuItem>
            <ContextMenuItem onSelect={() => actions.reveal(menuItem)}>
              {actions.revealLabel}
            </ContextMenuItem>
            <ContextMenuSeparator />
            <ContextMenuItem
              disabled={!actions.canOpenWorkflow(menuItem)}
              onSelect={() => actions.openWorkflow(menuItem)}
            >
              Open Workflow
            </ContextMenuItem>
          </>
        ) : null}
      </ContextMenuContent>
    </ContextMenu>
  );
}
