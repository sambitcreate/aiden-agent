import { FolderOpen, MoreHorizontal } from "lucide-react";
import * as React from "react";
import {
  AlertDialog,
  Button,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  EmptyState,
  Text,
  toast,
} from "../components/ui";
import { createImagesIpc } from "../lib/create-images-ipc";
import { openContextMenuFromKeyboard } from "../lib/keyboard-context-menu";
import type { CleanupRequest, CleanupResponse, GalleryItem } from "../shared/images/ipc-types";
import { groupGalleryByRun, imageCountLabel, relativeTime, runStateLabel } from "./gallery-core";
import { dispatchSendImageToChat, useRevealLabel } from "./viewer/use-image-actions";

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
const DEFAULT_PRUNE_KEEP = 20;

type CleanupAction = "prune-runs" | "clear-recovered";

/**
 * The workflow's generated images, newest run first. Each run has a Save All for its images;
 * a thumbnail opens the viewer over the whole history, and right-clicking offers save/copy/delete.
 * Includes manual history pruning & cache cleanup. No live region: the run headline is
 * the editor's only status.
 */
export function HistoryPanel({
  status,
  items,
  saveFolderLabel,
  now = Date.now(),
  onOpen,
  onSaveAll,
  onRevealFolder,
  onRetry,
  onSaveAs,
  onCopy,
  onReveal,
  onSendToChat,
  onDeleteImage,
  revealLabel,
  onCleanup,
  onCleanupComplete,
}: {
  status: "loading" | "ready" | "error";
  items: readonly GalleryItem[];
  saveFolderLabel: string;
  now?: number;
  onOpen(index: number): void;
  onSaveAll(assetIds: string[]): void;
  onRevealFolder(): void;
  onRetry(): void;
  onSaveAs?: (assetId: string) => void;
  onCopy?: (assetId: string) => void;
  onReveal?: (assetId: string) => void;
  onSendToChat?: (assetId: string) => void;
  onDeleteImage?: (assetId: string) => Promise<boolean>;
  revealLabel?: string;
  onCleanup?: (request: CleanupRequest) => Promise<CleanupResponse>;
  onCleanupComplete?: () => void;
}) {
  const [menuItem, setMenuItem] = React.useState<GalleryItem | null>(null);
  const [pendingDelete, setPendingDelete] = React.useState<GalleryItem | null>(null);
  const [pendingCleanup, setPendingCleanup] = React.useState<CleanupAction | null>(null);
  const [busy, setBusy] = React.useState(false);
  const busyRef = React.useRef(false);
  const fallbackRevealLabel = useRevealLabel();
  const revealActionLabel = revealLabel ?? fallbackRevealLabel;

  const runCleanup = async (op: CleanupAction) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const request: CleanupRequest =
        op === "prune-runs" ? { op: "prune-runs", keep: DEFAULT_PRUNE_KEEP } : { op: "clear-recovered" };
      const execute = onCleanup ?? createImagesIpc.cleanup;
      const result = await execute(request);
      if (result.ok) {
        if (op === "prune-runs") {
          toast(
            result.count === 0
              ? "No old runs to prune"
              : result.count === 1
                ? "Pruned 1 old run"
                : `Pruned ${result.count} old runs`,
          );
        } else {
          toast(
            result.count === 0
              ? "Cache is already clean"
              : result.count === 1
                ? "Cleared 1 unused cached image"
                : `Cleared ${result.count} unused cached images`,
          );
        }
        onCleanupComplete?.();
        onRetry();
      } else {
        toast.error(op === "prune-runs" ? "Aiden couldn't prune old runs." : "Aiden couldn't clear unused cache.");
      }
      setPendingCleanup(null);
    } catch {
      toast.error(op === "prune-runs" ? "Aiden couldn't prune old runs." : "Aiden couldn't clear unused cache.");
      setPendingCleanup(null);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const confirmDeleteImage = async () => {
    if (!pendingDelete || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      let ok = false;
      if (onDeleteImage) {
        ok = await onDeleteImage(pendingDelete.assetId);
      } else {
        const result = await createImagesIpc.imageAction({ op: "delete", assetId: pendingDelete.assetId });
        ok = result.ok;
        if (ok) {
          toast("Image deleted");
          onRetry();
        } else {
          toast.error("Aiden couldn't delete the image.");
        }
      }
      if (ok) setPendingDelete(null);
    } catch {
      toast.error("Aiden couldn't delete the image.");
      setPendingDelete(null);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  if (status === "loading" && items.length === 0) {
    return <Text variant="small" color="secondary" className="p-3">Loading images…</Text>;
  }
  if (status === "error" && items.length === 0) {
    return (
      <EmptyState
        placement="inline"
        title="Images couldn't be loaded"
        description="Your images are still saved. Try again in a moment."
        action={<Button size="small" variant="muted" onClick={onRetry}>Try Again</Button>}
      />
    );
  }

  const cleanupMenu = (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button size="small" variant="transparent" iconOnly aria-label="History actions" title="History actions">
          <MoreHorizontal aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuItem onSelect={() => setPendingCleanup("prune-runs")}>Prune old runs…</DropdownMenuItem>
        <DropdownMenuItem onSelect={() => setPendingCleanup("clear-recovered")}>Clear unused cache</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );

  const footer = (
    // Leading-aligned: the app's floating Live control sits in the bottom-right corner.
    <footer className="image-history-footer flex flex-wrap items-center gap-x-2">
      {saveFolderLabel ? (
        <>
          <Text variant="small" color="secondary" className="min-w-0">Saved to {saveFolderLabel}</Text>
          <Button size="small" variant="transparent" onClick={onRevealFolder}>
            <FolderOpen aria-hidden="true" />
            Show Folder
          </Button>
        </>
      ) : null}
      {cleanupMenu}
    </footer>
  );

  const dialogs = (
    <>
      <AlertDialog
        open={pendingDelete !== null}
        onOpenChange={(next) => {
          if (!next && !busy) setPendingDelete(null);
        }}
        title="Delete image?"
        description="This permanently deletes this image from Aiden. This cannot be undone."
        confirmLabel="Delete"
        confirmVariant="destructive"
        busy={busy}
        onConfirm={() => void confirmDeleteImage()}
      />
      <AlertDialog
        open={pendingCleanup !== null}
        onOpenChange={(next) => {
          if (!next && !busy) setPendingCleanup(null);
        }}
        title={pendingCleanup === "prune-runs" ? "Prune old runs?" : "Clear unused cache?"}
        description={
          pendingCleanup === "prune-runs"
            ? `Keeps the ${DEFAULT_PRUNE_KEEP} most recent runs per workflow and permanently removes older finished runs and their unreferenced images.`
            : "Removes orphaned cached images that are no longer referenced by any workflow or run."
        }
        confirmLabel={pendingCleanup === "prune-runs" ? "Prune Runs" : "Clear Cache"}
        confirmVariant="destructive"
        busy={busy}
        onConfirm={() => {
          if (pendingCleanup) void runCleanup(pendingCleanup);
        }}
      />
    </>
  );

  if (items.length === 0) {
    return (
      <div className="flex min-h-0 flex-1 flex-col">
        <EmptyState
          placement="inline"
          className="flex-1"
          title="No images yet"
          description={`Run the workflow and every image it makes appears here${saveFolderLabel ? `, and is saved to ${saveFolderLabel}` : ""}.`}
        />
        {footer}
        {dialogs}
      </div>
    );
  }
  const groups = groupGalleryByRun(items);
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <ContextMenu>
        <ContextMenuTrigger asChild>
          <div
            className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-3"
            onKeyDown={openContextMenuFromKeyboard}
            onContextMenu={(event) => {
              const tile = (event.target as HTMLElement).closest<HTMLElement>("[data-history-index]");
              const picked = tile ? items[Number(tile.dataset.historyIndex)] : undefined;
              if (!picked) {
                event.preventDefault();
                return;
              }
              setMenuItem(picked);
            }}
          >
            {groups.map((group) => {
              const when = relativeTime(group.createdAt, now, (timestamp) => dateFormat.format(timestamp));
              const count = imageCountLabel(group.entries.length);
              const heading = [when, runStateLabel(group.runState), count].filter(Boolean).join(" · ");
              return (
                <section key={group.runId} aria-label={`Run ${heading}`} className="flex flex-col gap-2">
                  <header className="flex items-center gap-2">
                    <Text as="h3" variant="small" color="secondary" className="min-w-0 flex-1" truncate>{heading}</Text>
                    <Button
                      size="small"
                      variant="transparent"
                      aria-label={`Save all ${count} from this run…`}
                      onClick={() => onSaveAll(group.entries.map((entry) => entry.item.assetId))}
                    >
                      Save All…
                    </Button>
                  </header>
                  <ul className="image-history-grid" aria-label="Images from this run">
                    {group.entries.map(({ item, index, key }) => (
                      <li key={key}>
                        <button
                          type="button"
                          className="image-thumb"
                          data-history-index={index}
                          aria-label={`Open image ${index + 1} of ${items.length}`}
                          onClick={() => onOpen(index)}
                        >
                          {item.thumbUrl ? (
                            <img src={item.thumbUrl} alt="" loading="lazy" decoding="async" draggable={false} />
                          ) : (
                            <div className="image-gallery-placeholder" aria-hidden="true" />
                          )}
                        </button>
                      </li>
                    ))}
                  </ul>
                </section>
              );
            })}
          </div>
        </ContextMenuTrigger>
        <ContextMenuContent>
          {menuItem ? (
            <>
              {onSaveAs ? <ContextMenuItem onSelect={() => onSaveAs(menuItem.assetId)}>Save…</ContextMenuItem> : null}
              {onCopy ? <ContextMenuItem onSelect={() => onCopy(menuItem.assetId)}>Copy Image</ContextMenuItem> : null}
              {onReveal ? <ContextMenuItem onSelect={() => onReveal(menuItem.assetId)}>{revealActionLabel}</ContextMenuItem> : null}
              {onSaveAs || onCopy || onReveal ? <ContextMenuSeparator /> : null}
              <ContextMenuItem onSelect={() => (onSendToChat ?? dispatchSendImageToChat)(menuItem.assetId)}>
                Send to Chat
              </ContextMenuItem>
              <ContextMenuSeparator />
              <ContextMenuItem color="status-red" onSelect={() => setPendingDelete(menuItem)}>
                Delete Image
              </ContextMenuItem>
            </>
          ) : null}
        </ContextMenuContent>
      </ContextMenu>
      {footer}
      {dialogs}
    </div>
  );
}
