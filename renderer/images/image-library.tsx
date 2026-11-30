import { FolderOpen, Trash2, Workflow } from "lucide-react";
import * as React from "react";
import { AlertDialog, Button, EmptyState, Text } from "../components/ui";
import { isEscapeKey } from "../lib/dismiss-key";
import { hasOpenLayer, isOverlayLayer } from "../lib/layer-stack";
import { GALLERY_MAX_ITEMS, SAVE_ALL_MAX_IMAGES, type GalleryItem } from "../shared/images/ipc-types";
import type { ImageModelOption } from "../shared/images/port";
import { galleryEntryKeys, imageCountLabel, viewerPosition, viewerTargetAt, type ViewerTarget } from "./gallery-core";
import {
  EMPTY_LIBRARY_FILTERS,
  filterLibrary,
  libraryFacets,
  pruneEntrySelection,
  saveAllSelection,
  sectionByDay,
  selectEntryRange,
  selectedAssetIds,
  toggleEntrySelection,
  workflowAvailable,
  type LibraryFilters,
} from "./library-core";
import { LibraryGrid, libraryTileFor } from "./library-grid";
import { LibraryToolbar } from "./library-toolbar";
import type { GalleryState } from "./use-gallery";
import { ImageViewer, type ViewerAction } from "./viewer/image-viewer";
import { useRevealLabel, type ImageActions } from "./viewer/use-image-actions";

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
const numberFormat = new Intl.NumberFormat();

/**
 * All Images: every workflow's generated images in day sections, with search, workflow and
 * model filters, a sort, multi-select batch save/delete, Save All for what is shown, and
 * the viewer over the filtered set.
 */
export function ImageLibrary({
  gallery,
  models = [],
  actions,
  liveWorkflowIds,
  onOpenWorkflow,
  now = Date.now(),
}: {
  gallery: Pick<GalleryState, "status" | "items" | "saveFolderLabel"> & { refresh(): void };
  models?: readonly ImageModelOption[];
  actions: ImageActions;
  /** The workflows that exist now, or null while they are loading. */
  liveWorkflowIds: ReadonlySet<string> | null;
  onOpenWorkflow(workflowId: string): void;
  now?: number;
}) {
  const [filters, setFilters] = React.useState<LibraryFilters>(EMPTY_LIBRARY_FILTERS);
  const [focusIndex, setFocusIndex] = React.useState(0);
  const [viewing, setViewing] = React.useState<ViewerTarget | null>(null);
  const [selectMode, setSelectMode] = React.useState(false);
  const [selectedKeys, setSelectedKeys] = React.useState<Set<string>>(() => new Set());
  const [pendingDelete, setPendingDelete] = React.useState<readonly string[] | null>(null);
  const [deleting, setDeleting] = React.useState(false);
  const deletingRef = React.useRef(false);
  const selectionAnchor = React.useRef<number | null>(null);
  const grid = React.useRef<HTMLDivElement>(null);
  const fallbackRevealLabel = useRevealLabel();
  const revealActionLabel = actions.revealLabel ?? fallbackRevealLabel;
  const { items, status, saveFolderLabel } = gallery;

  const shown = React.useMemo(() => filterLibrary(items, filters, models), [items, filters, models]);
  const shownKeys = React.useMemo(() => galleryEntryKeys(shown), [shown]);
  const facets = React.useMemo(() => libraryFacets(items, filters, models), [items, filters, models]);
  const sections = React.useMemo(() => sectionByDay(shown, now, (timestamp) => dateFormat.format(timestamp)), [shown, now]);
  const viewerIndex = viewerPosition(shown, viewing);
  const canDelete = Boolean(actions.deleteImage || actions.deleteImages);

  // Keep selected entries aligned with the visible filtered set.
  React.useEffect(() => {
    setSelectedKeys((current) => {
      if (current.size === 0) return current;
      const pruned = pruneEntrySelection(current, shownKeys);
      return pruned.size === current.size ? current : pruned;
    });
  }, [shownKeys]);

  const exitSelectMode = React.useCallback(() => {
    setSelectMode(false);
    setSelectedKeys(new Set());
    selectionAnchor.current = null;
  }, []);

  const toggleSelectMode = React.useCallback(() => {
    setSelectMode((current) => {
      if (current) {
        setSelectedKeys(new Set());
        selectionAnchor.current = null;
        return false;
      }
      return true;
    });
  }, []);

  const handleToggleSelect = React.useCallback(
    (index: number, entryKey: string, shiftKey: boolean) => {
      setSelectedKeys((current) => {
        if (shiftKey && selectionAnchor.current !== null) {
          return selectEntryRange(shownKeys, current, selectionAnchor.current, index);
        }
        return toggleEntrySelection(current, entryKey);
      });
      selectionAnchor.current = index;
    },
    [shownKeys],
  );

  // Pressing Escape exits multi-select mode when no overlay or viewer is open.
  React.useEffect(() => {
    if (!selectMode || viewerIndex !== null || pendingDelete !== null) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || !isEscapeKey(event)) return;
      if (hasOpenLayer(isOverlayLayer)) return;
      event.preventDefault();
      exitSelectMode();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [selectMode, viewerIndex, pendingDelete, exitSelectMode]);

  // The viewer hands focus back to the thumbnail of the image it closed on, found by entry identity:
  // a gallery refresh or a new run's images can move it to another position meanwhile.
  const lastViewed = React.useRef<ViewerTarget | null>(null);
  const view = (index: number) => {
    const target = viewerTargetAt(shown, index);
    if (!target) return;
    lastViewed.current = target;
    setViewing(target);
  };

  const changeFilters = (next: LibraryFilters) => {
    setFilters(next);
    setFocusIndex(0);
  };
  const clearFilters = () => changeFilters({ ...EMPTY_LIBRARY_FILTERS, sort: filters.sort });
  const canOpenWorkflow = React.useCallback((item: GalleryItem) => workflowAvailable(item, liveWorkflowIds), [liveWorkflowIds]);
  const openWorkflow = React.useCallback(
    (item: GalleryItem) => {
      if (!workflowAvailable(item, liveWorkflowIds)) return;
      setViewing(null);
      onOpenWorkflow(item.workflowId);
    },
    [liveWorkflowIds, onOpenWorkflow],
  );
  const viewerActions = React.useMemo<ViewerAction[]>(
    () => [{ id: "open-workflow", label: "Open Workflow", icon: <Workflow aria-hidden="true" />, disabled: (item) => !canOpenWorkflow(item), onSelect: openWorkflow }],
    [canOpenWorkflow, openWorkflow],
  );

  const handleConfirmDelete = async () => {
    if (!pendingDelete || pendingDelete.length === 0 || deletingRef.current) return;
    deletingRef.current = true;
    setDeleting(true);
    try {
      const targetIds = pendingDelete;
      let anyDeleted = false;
      if (targetIds.length === 1 && actions.deleteImage) {
        anyDeleted = await actions.deleteImage(targetIds[0]!);
      } else if (actions.deleteImages) {
        const result = await actions.deleteImages(targetIds);
        anyDeleted = result.deleted.length > 0;
      } else if (actions.deleteImage) {
        for (const assetId of targetIds) {
          if (await actions.deleteImage(assetId)) anyDeleted = true;
        }
      }
      setPendingDelete(null);
      if (anyDeleted) {
        const removed = new Set(targetIds);
        setSelectedKeys((current) => {
          if (current.size === 0) return current;
          const next = new Set<string>();
          shown.forEach((item, index) => {
            const key = shownKeys[index];
            if (key && current.has(key) && !removed.has(item.assetId)) next.add(key);
          });
          return next;
        });
        gallery.refresh();
      }
    } finally {
      deletingRef.current = false;
      setDeleting(false);
    }
  };

  const footer = saveFolderLabel ? (
    // Leading-aligned: the app's floating Live control sits in the bottom-right corner.
    <footer className="image-history-footer image-library-footer flex flex-wrap items-center gap-x-2">
      <Text variant="small" color="secondary" className="min-w-0">
        Saved to {saveFolderLabel}
        {items.length >= GALLERY_MAX_ITEMS ? ` · Showing the newest ${numberFormat.format(GALLERY_MAX_ITEMS)} images` : ""}
      </Text>
      <Button size="small" variant="transparent" onClick={actions.revealFolder}>
        <FolderOpen aria-hidden="true" />
        Show Folder
      </Button>
    </footer>
  ) : null;

  if (items.length === 0) {
    let body: React.ReactNode;
    if (status === "loading") body = <Text variant="small" color="secondary" className="px-6 py-4">Loading images…</Text>;
    else if (status === "error") {
      body = (
        <EmptyState
          role="alert"
          title="Images couldn't be loaded"
          description="Your images are still saved. Try again in a moment."
          action={<Button size="small" variant="muted" onClick={gallery.refresh}>Try Again</Button>}
        />
      );
    } else {
      body = (
        <EmptyState
          title="No images yet"
          description={`Run any workflow and every image it makes lands here${saveFolderLabel ? `, and is saved to ${saveFolderLabel} automatically` : ""}.`}
        />
      );
    }
    return (
      <div className="flex min-h-0 flex-1 flex-col">
        <div className="min-h-0 flex-1 overflow-y-auto">{body}</div>
        {footer}
      </div>
    );
  }

  const selection = saveAllSelection(shown);
  const selectedIds = selectMode ? selectedAssetIds(shown, shownKeys, selectedKeys) : [];
  const selectedCount = selectedKeys.size;
  const countText = selectMode
    ? `${numberFormat.format(selectedCount)} selected`
    : shown.length === items.length
      ? imageCountLabel(items.length)
      : `${numberFormat.format(shown.length)} of ${imageCountLabel(items.length)}`;
  const deleteCount = pendingDelete?.length ?? 0;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 flex-col gap-2 px-6 pb-3">
        <LibraryToolbar
          filters={filters}
          onFiltersChange={changeFilters}
          facets={facets}
          selectMode={selectMode}
          onToggleSelectMode={toggleSelectMode}
        />
        <div className="flex min-h-7 flex-wrap items-center gap-2">
          <Text variant="small" color="secondary" role="status" className="min-w-0 flex-1" truncate>{countText}</Text>
          {selectMode ? (
            <>
              {selectedCount < shown.length && shown.length > 0 ? (
                <Button
                  size="small"
                  variant="transparent"
                  onClick={() => {
                    setSelectedKeys(new Set(shownKeys));
                    selectionAnchor.current = shownKeys.length > 0 ? 0 : null;
                  }}
                >
                  Select All
                </Button>
              ) : null}
              {selectedCount > 0 ? (
                <Button
                  size="small"
                  variant="transparent"
                  onClick={() => {
                    setSelectedKeys(new Set());
                    selectionAnchor.current = null;
                  }}
                >
                  Clear
                </Button>
              ) : null}
              <Button
                size="small"
                variant="muted"
                disabled={selectedIds.length === 0}
                onClick={() => actions.saveAll(selectedIds.slice(0, SAVE_ALL_MAX_IMAGES))}
              >
                Save Selected…
              </Button>
              {canDelete ? (
                <Button
                  size="small"
                  variant="destructive"
                  disabled={selectedIds.length === 0}
                  onClick={() => setPendingDelete(selectedIds)}
                >
                  <Trash2 aria-hidden="true" />
                  Delete Selected…
                </Button>
              ) : null}
            </>
          ) : (
            <>
              {selection.capped ? (
                <Text variant="small" color="secondary">Saves the first {SAVE_ALL_MAX_IMAGES} of {numberFormat.format(selection.total)}</Text>
              ) : null}
              {shown.length > 0 ? (
                <Button
                  size="small"
                  variant="muted"
                  aria-label={selection.capped ? `Save the first ${SAVE_ALL_MAX_IMAGES} of ${selection.total} images…` : `Save all ${imageCountLabel(selection.total)}…`}
                  onClick={() => actions.saveAll(selection.assetIds)}
                >
                  Save All…
                </Button>
              ) : null}
            </>
          )}
        </div>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-6 pb-4">
        {shown.length === 0 ? (
          <EmptyState
            title="No matching images"
            description="Nothing matches this search and these filters."
            action={<Button size="small" variant="muted" onClick={clearFilters}>Clear Filters</Button>}
          />
        ) : (
          <LibraryGrid
            sections={sections}
            count={shown.length}
            focusIndex={focusIndex}
            onFocusIndexChange={setFocusIndex}
            gridRef={grid}
            selectMode={selectMode}
            selectedKeys={selectedKeys}
            onToggleSelect={handleToggleSelect}
            actions={{
              open: view,
              saveAs: (item) => actions.saveAs(item.assetId),
              copy: (item) => actions.copy(item.assetId),
              reveal: (item) => actions.reveal(item.assetId),
              openWorkflow,
              canOpenWorkflow,
              sendToChat: actions.sendToChat ? (item) => actions.sendToChat!(item.assetId) : undefined,
              deleteImage: canDelete ? (item) => setPendingDelete([item.assetId]) : undefined,
              revealLabel: revealActionLabel,
            }}
          />
        )}
      </div>
      {footer}
      <ImageViewer
        items={shown}
        index={viewerIndex}
        onIndexChange={view}
        onClose={() => {
          const at = viewerPosition(shown, lastViewed.current);
          if (at !== null) setFocusIndex(at);
          setViewing(null);
        }}
        actions={actions}
        models={models}
        saveFolderLabel={saveFolderLabel}
        extraActions={viewerActions}
        returnFocus={() => (lastViewed.current === null ? null : libraryTileFor(grid.current, lastViewed.current.entryKey))}
      />
      <AlertDialog
        open={pendingDelete !== null}
        onOpenChange={(next) => {
          if (!next && !deleting) setPendingDelete(null);
        }}
        title={deleteCount === 1 ? "Delete image?" : `Delete ${numberFormat.format(deleteCount)} images?`}
        description={
          deleteCount === 1
            ? "This permanently deletes this image from Aiden. This cannot be undone."
            : "This permanently deletes the selected images from Aiden. This cannot be undone."
        }
        confirmLabel="Delete"
        confirmVariant="destructive"
        busy={deleting}
        onConfirm={() => void handleConfirmDelete()}
      />
    </div>
  );
}
