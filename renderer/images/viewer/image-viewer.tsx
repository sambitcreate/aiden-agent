import { ChevronLeft, ChevronRight, Columns2, SlidersHorizontal, Trash2, ZoomIn, ZoomOut } from "lucide-react";
import * as React from "react";
import { AlertDialog, Button, Dialog, Text, toast } from "../../components/ui";
import type { GalleryItem } from "../../shared/images/ipc-types";
import type { ImageModelOption } from "../../shared/images/port";
import { galleryEntryKeys } from "../gallery-core";
import { ownValue } from "../run-view-core";
import { dispatchSendImageToChat, useRevealLabel, type ImageActions } from "./use-image-actions";
import {
  adjacentIndexAfterAssetDelete,
  resolveCompareIndex,
  stepIndex,
  type ViewerCompareMode,
} from "./viewer-core";
import { ViewerFilmstrip, ViewerPanel, type ViewerAction } from "./viewer-panel";
import { ViewerCompareStage, ViewerStage, type StageZoom } from "./viewer-stage";

export type { ViewerAction } from "./viewer-panel";

export interface ImageViewerProps {
  /** The set being viewed: one node's images, a workflow's history, or the whole library. */
  items: readonly GalleryItem[];
  /** The viewed image; null while the viewer is closed. */
  index: number | null;
  onIndexChange(index: number): void;
  onClose(): void;
  actions: ImageActions;
  /** The configured image models, for display names in Details. */
  models?: readonly ImageModelOption[];
  saveFolderLabel?: string;
  /** Host actions on the viewed image, such as Use as Input or Open Workflow. */
  extraActions?: readonly ViewerAction[];
  returnFocus?: () => HTMLElement | null;
}

const isTextEntry = (target: EventTarget | null) =>
  target instanceof HTMLElement &&
  (target.isContentEditable ||
    ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName) ||
    target.getAttribute("role") === "slider");

const stageAlt = (item: GalleryItem, index: number) => {
  const prompt = item.prompt?.trim();
  if (!prompt) return `Generated image ${index + 1}`;
  return prompt.length > 120 ? `${prompt.slice(0, 119)}…` : prompt;
};

/**
 * The full-window image viewer. Shows the thumbnail at once and swaps to the original once it
 * has decoded; ← and → step, Home and End jump, Esc closes. Supports interactive compare mode
 * (slider & side-by-side), Send to Chat, and confirmed single-image delete.
 */
export function ImageViewer({
  items,
  index,
  onIndexChange,
  onClose,
  actions,
  models,
  saveFolderLabel,
  extraActions,
  returnFocus,
}: ImageViewerProps) {
  const open = index !== null && items.length > 0;
  const active = open ? Math.min(Math.max(index, 0), items.length - 1) : 0;
  const entryKeys = React.useMemo(() => galleryEntryKeys(items), [items]);
  const item = open ? items[active] : undefined;
  const activeEntryKey = open ? entryKeys[active] : undefined;
  const [originals, setOriginals] = React.useState<Record<string, string>>({});
  const [loadingAssetId, setLoadingAssetId] = React.useState<string | null>(null);
  const [zoom, setZoom] = React.useState<StageZoom | null>(null);
  const [comparing, setComparing] = React.useState(false);
  const [compareMode, setCompareMode] = React.useState<ViewerCompareMode>("slider");
  const [compareIndex, setCompareIndex] = React.useState<number | null>(null);
  const [split, setSplit] = React.useState(50);
  const [confirmDelete, setConfirmDelete] = React.useState(false);
  const [deleting, setDeleting] = React.useState(false);
  const deletingRef = React.useRef(false);
  const fallbackRevealLabel = useRevealLabel();

  const canCompare = items.length >= 2;
  const effectiveComparing = open && comparing && canCompare;
  const resolvedCompareIndex = effectiveComparing ? resolveCompareIndex(active, compareIndex, items.length) : null;
  const compareItem = resolvedCompareIndex !== null ? items[resolvedCompareIndex] : undefined;

  React.useEffect(() => {
    if (!open || !canCompare) {
      setComparing(false);
      setCompareIndex(null);
    }
    if (!open) setConfirmDelete(false);
  }, [open, canCompare]);

  const navigation = React.useRef({ active, count: items.length, onIndexChange, confirmDelete });
  navigation.current = { active, count: items.length, onIndexChange, confirmDelete };

  const assetId = item?.assetId;
  const loaded = assetId !== undefined && ownValue(originals, assetId) !== undefined;
  React.useEffect(() => {
    if (assetId === undefined || loaded) {
      setLoadingAssetId(null);
      return;
    }
    let cancelled = false;
    setLoadingAssetId(assetId);
    void (async () => {
      try {
        const url = await actions.view(assetId);
        if (!url || cancelled) return;
        // Decode before the swap, so the thumbnail never blanks while the original loads.
        const image = document.createElement("img");
        image.src = url;
        try {
          await image.decode();
        } catch {
          if (!cancelled) toast.error("Aiden couldn't display the full-size image.");
          return;
        }
        if (!cancelled) setOriginals((current) => ({ ...current, [assetId]: url }));
      } finally {
        if (!cancelled) setLoadingAssetId((current) => (current === assetId ? null : current));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [assetId, loaded, actions]);

  // Also decode the comparison target's original when Compare mode is active.
  const compareAssetId = compareItem?.assetId;
  const compareLoaded = compareAssetId !== undefined && ownValue(originals, compareAssetId) !== undefined;
  React.useEffect(() => {
    if (compareAssetId === undefined || compareLoaded || compareAssetId === assetId) return;
    let cancelled = false;
    void (async () => {
      const url = await actions.view(compareAssetId);
      if (!url || cancelled) return;
      const image = document.createElement("img");
      image.src = url;
      try {
        await image.decode();
      } catch {
        return;
      }
      if (!cancelled) setOriginals((current) => ({ ...current, [compareAssetId]: url }));
    })();
    return () => {
      cancelled = true;
    };
  }, [compareAssetId, compareLoaded, assetId, actions]);

  React.useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      const { active: current, count, onIndexChange: change, confirmDelete: deletingOpen } = navigation.current;
      if (deletingOpen || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || isTextEntry(event.target)) return;
      const next =
        event.key === "ArrowLeft" ? stepIndex(current, -1, count)
        : event.key === "ArrowRight" ? stepIndex(current, 1, count)
        : event.key === "Home" ? 0
        : event.key === "End" ? count - 1
        : null;
      if (next === null) return;
      event.preventDefault();
      if (next !== current) change(next);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [open]);

  const handleConfirmDelete = async () => {
    if (!item || !actions.deleteImage || deletingRef.current) return;
    deletingRef.current = true;
    setDeleting(true);
    try {
      const nextIdx = adjacentIndexAfterAssetDelete(items, active, item.assetId);
      const ok = await actions.deleteImage(item.assetId);
      if (ok) {
        setConfirmDelete(false);
        if (nextIdx !== null) onIndexChange(nextIdx);
        else onClose();
      }
    } finally {
      deletingRef.current = false;
      setDeleting(false);
    }
  };

  return (
    <>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          if (!next && !deleting) onClose();
        }}
        title={item?.nodeTitle ?? "Generated image"}
        confirmHidden
        size="full"
        returnFocus={returnFocus}
      >
        {item ? (
          <div className="image-viewer">
            <div className="image-viewer-main">
              {effectiveComparing && compareItem && resolvedCompareIndex !== null ? (
                <ViewerCompareStage
                  beforeSrc={ownValue(originals, compareItem.assetId) ?? compareItem.thumbUrl}
                  afterSrc={ownValue(originals, item.assetId) ?? item.thumbUrl}
                  beforeAlt={stageAlt(compareItem, resolvedCompareIndex)}
                  afterAlt={stageAlt(item, active)}
                  beforeLabel={`A · #${resolvedCompareIndex + 1}`}
                  afterLabel={`B · #${active + 1}`}
                  mode={compareMode}
                  split={split}
                  onSplitChange={setSplit}
                />
              ) : (
                <ViewerStage
                  item={item}
                  entryKey={activeEntryKey}
                  src={ownValue(originals, item.assetId) ?? item.thumbUrl}
                  alt={stageAlt(item, active)}
                  loadingOriginal={loadingAssetId === item.assetId}
                  onDragOut={() => actions.drag(item.assetId)}
                  onZoomState={setZoom}
                />
              )}
              <div role="toolbar" aria-label="Viewer" className="flex flex-wrap items-center justify-center gap-1">
                <Button size="small" variant="transparent" iconOnly aria-label="Previous image" disabled={active === 0} onClick={() => onIndexChange(active - 1)}>
                  <ChevronLeft aria-hidden="true" />
                </Button>
                <Button size="small" variant="transparent" iconOnly aria-label="Next image" disabled={active >= items.length - 1} onClick={() => onIndexChange(active + 1)}>
                  <ChevronRight aria-hidden="true" />
                </Button>
                {!effectiveComparing ? (
                  <>
                    <Button
                      size="small"
                      variant="transparent"
                      iconOnly
                      aria-label="Zoom out"
                      disabled={!zoom?.canZoomOut}
                      onClick={() => zoom?.zoomOut()}
                    >
                      <ZoomOut aria-hidden="true" />
                    </Button>
                    <Text variant="small" color="secondary" className="min-w-11 text-center tabular-nums">
                      {zoom ? `${zoom.percent}%` : "100%"}
                    </Text>
                    <Button
                      size="small"
                      variant="transparent"
                      iconOnly
                      aria-label="Zoom in"
                      disabled={!zoom?.canZoomIn}
                      onClick={() => zoom?.zoomIn()}
                    >
                      <ZoomIn aria-hidden="true" />
                    </Button>
                    <Button size="small" variant="transparent" aria-pressed={zoom?.actual ?? false} disabled={!zoom || (!zoom.actual && !zoom.zoomable)} onClick={() => zoom?.toggle()}>
                      {zoom?.actual ? "Fit to Window" : "Actual Size"}
                    </Button>
                  </>
                ) : null}
                <Button
                  size="small"
                  variant={effectiveComparing ? "muted" : "transparent"}
                  aria-pressed={effectiveComparing}
                  disabled={!canCompare}
                  onClick={() => {
                    setComparing((current) => {
                      const next = !current;
                      if (next) setCompareIndex((prev) => resolveCompareIndex(active, prev, items.length));
                      return next;
                    });
                  }}
                >
                  <Columns2 aria-hidden="true" />
                  Compare
                </Button>
                {effectiveComparing ? (
                  <>
                    <Button
                      size="small"
                      variant={compareMode === "slider" ? "muted" : "transparent"}
                      aria-pressed={compareMode === "slider"}
                      onClick={() => setCompareMode("slider")}
                    >
                      <SlidersHorizontal aria-hidden="true" />
                      Slider
                    </Button>
                    <Button
                      size="small"
                      variant={compareMode === "side-by-side" ? "muted" : "transparent"}
                      aria-pressed={compareMode === "side-by-side"}
                      onClick={() => setCompareMode("side-by-side")}
                    >
                      <Columns2 aria-hidden="true" />
                      Side-by-Side
                    </Button>
                  </>
                ) : null}
                {actions.deleteImage ? (
                  <Button
                    size="small"
                    variant="transparent"
                    iconOnly
                    aria-label="Delete image"
                    title="Delete image"
                    onClick={() => setConfirmDelete(true)}
                  >
                    <Trash2 aria-hidden="true" />
                  </Button>
                ) : null}
              </div>
              <ViewerFilmstrip
                items={items}
                index={active}
                onSelect={onIndexChange}
                compareIndex={resolvedCompareIndex}
                onSelectCompare={effectiveComparing ? (position) => setCompareIndex(position) : undefined}
              />
            </div>
            <ViewerPanel
              item={item}
              entryKey={activeEntryKey}
              index={active}
              count={items.length}
              models={models}
              saveFolderLabel={saveFolderLabel}
              revealLabel={actions.revealLabel ?? fallbackRevealLabel}
              actions={extraActions}
              onSave={() => actions.saveAs(item.assetId)}
              onCopy={() => actions.copy(item.assetId)}
              onReveal={() => actions.reveal(item.assetId)}
              onSendToChat={() => (actions.sendToChat ?? dispatchSendImageToChat)(item.assetId)}
            />
          </div>
        ) : null}
      </Dialog>
      <AlertDialog
        open={confirmDelete}
        onOpenChange={(next) => {
          if (!next && !deleting) setConfirmDelete(false);
        }}
        title="Delete image?"
        description="This permanently deletes this image from Aiden. This cannot be undone."
        confirmLabel="Delete"
        confirmVariant="destructive"
        busy={deleting}
        onConfirm={() => void handleConfirmDelete()}
      />
    </>
  );
}
