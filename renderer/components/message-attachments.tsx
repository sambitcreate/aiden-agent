import * as React from "react";
import {
  ChevronLeft,
  ChevronRight,
  Copy,
  Download,
  Expand,
  FileImage,
  FileText,
  Maximize2,
} from "lucide-react";
import type { Attachment } from "../lib/types";
import { cn } from "../lib/ui-utils";
import { imagePixelSize } from "../shared/image-dimensions";
import {
  isCanonicalDocumentMimeType,
  isCanonicalRasterImageMimeType,
} from "../shared/attachment-contract";
import { withoutGrabbedElementThumbnails } from "../shared/browser-element-grab";
import { chatsApi } from "../lib/ipc";
import { Button } from "./ui-core";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
  Dialog,
} from "./ui-overlays";
import { toast } from "./ui-toast";

const EMPTY_FAILED_IMAGE_IDS: ReadonlySet<string> = new Set();
const inlineDataUrlCache = new WeakMap<Attachment, string>();

/** Zero-allocation predicate for whether an attachment has a loadable inline image source. */
export function hasInlineImageSource(attachment: Attachment): boolean {
  if (attachment.kind !== "image" || !isCanonicalRasterImageMimeType(attachment.mimeType)) {
    return false;
  }
  return Boolean(attachment.data || attachment.url?.startsWith("aiden-attachment:"));
}

/**
 * What an `<img>` loads for an image attachment: its inline bytes, or the
 * private `aiden-attachment:` link of an image stored beside the chat.
 * Inline base64 data URIs are cached per attachment object so multi-MB strings
 * are never rebuilt across renders.
 */
export function inlineImageSource(attachment: Attachment): string | undefined {
  if (attachment.kind !== "image" || !isCanonicalRasterImageMimeType(attachment.mimeType)) {
    return undefined;
  }
  if (attachment.data) {
    const cached = inlineDataUrlCache.get(attachment);
    if (cached) return cached;
    const url = `data:${attachment.mimeType};base64,${attachment.data}`;
    inlineDataUrlCache.set(attachment, url);
    return url;
  }
  return attachment.url?.startsWith("aiden-attachment:") ? attachment.url : undefined;
}

function hasInlineDocumentSource(attachment: Attachment): boolean {
  if (attachment.kind !== "document" || !isCanonicalDocumentMimeType(attachment.mimeType)) {
    return false;
  }
  return Boolean(attachment.url?.startsWith("aiden-attachment:") || attachment.data);
}

/**
 * What a PDF viewer loads for a document attachment: its private
 * `aiden-attachment://document/...` link when stored beside the chat, or its
 * inline base64 bytes while still unsaved.
 */
export function inlineDocumentSource(attachment: Attachment): string | undefined {
  if (attachment.kind !== "document" || !isCanonicalDocumentMimeType(attachment.mimeType)) {
    return undefined;
  }
  if (attachment.url?.startsWith("aiden-attachment:")) return attachment.url;
  if (attachment.data) return `data:${attachment.mimeType};base64,${attachment.data}`;
  return undefined;
}

/** Pixel size from the image's header bytes, or the size recorded when it was stored. */
function attachmentPixelSize(
  attachment: Attachment,
): { width: number; height: number } | undefined {
  if (attachment.data) return imagePixelSize(attachment.mimeType, attachment.data);
  return attachment.width && attachment.height
    ? { width: attachment.width, height: attachment.height }
    : undefined;
}

function fileSize(size: number): string {
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${Math.round(size / 1024)} KB`;
  return `${(size / 1024 / 1024).toFixed(1)} MB`;
}

function AttachmentCard({
  attachment,
  onOpenDocument,
}: {
  attachment: Attachment;
  onOpenDocument?: (attachment: Attachment, trigger: HTMLButtonElement) => void;
}) {
  if (attachment.kind === "document") {
    const documentSource = inlineDocumentSource(attachment);
    const body = (
      <>
        <span
          aria-hidden="true"
          className="grid size-8 shrink-0 place-items-center rounded-md bg-accent/15 text-accent-text"
        >
          <FileText className="size-4" />
        </span>
        <div className="min-w-0 text-left">
          <div className="max-w-[14rem] truncate text-small font-medium text-primary">
            {attachment.name}
          </div>
          <div className="text-mini text-tertiary">{fileSize(attachment.size)} · PDF</div>
        </div>
      </>
    );
    if (documentSource && onOpenDocument) {
      return (
        <button
          type="button"
          data-attachment-preview-id={attachment.id}
          data-attachment-kind="document"
          aria-label={`Open ${attachment.name} preview`}
          onClick={(event) => onOpenDocument(attachment, event.currentTarget)}
          className="flex min-w-0 items-center gap-2.5 rounded-lg bg-control px-2.5 py-2 outline-none transition-colors hover:bg-control-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring motion-reduce:transition-none"
        >
          {body}
        </button>
      );
    }
    return (
      <div
        data-attachment-kind="document"
        className="flex min-w-0 items-center gap-2.5 rounded-lg bg-control px-2.5 py-2"
      >
        {body}
      </div>
    );
  }
  const Icon = attachment.kind === "image" ? FileImage : FileText;
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-lg bg-control px-2.5 py-2">
      <Icon aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
      <div className="min-w-0">
        <div className="max-w-[14rem] truncate text-small text-primary">{attachment.name}</div>
        <div className="text-mini text-tertiary">{fileSize(attachment.size)}</div>
      </div>
    </div>
  );
}

interface PreviewSession {
  items: readonly Attachment[];
  activeId: string;
  imageActions?: MessageImageActions;
}

function isEditableKeyboardTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

function deduplicatePreviewItems(
  items: readonly Attachment[],
  failedImageIds: ReadonlySet<string>,
): Attachment[] {
  const unique: Attachment[] = [];
  const seen = new Set<string>();
  for (const item of items) {
    if (seen.has(item.id)) continue;
    const isLoadableImage = !failedImageIds.has(item.id) && hasInlineImageSource(item);
    const isLoadableDocument = hasInlineDocumentSource(item);
    if (!isLoadableImage && !isLoadableDocument) continue;
    seen.add(item.id);
    unique.push(item);
  }
  return unique;
}

export interface MessageAttachmentPreviewController {
  failedImageIds: ReadonlySet<string>;
  openPreview: (
    attachment: Attachment,
    trigger: HTMLButtonElement,
    gallery?: readonly Attachment[],
    imageActions?: MessageImageActions,
  ) => void;
  markDecodeFailed: (attachment: Attachment) => void;
}

const MessageAttachmentPreviewContext = React.createContext<
  MessageAttachmentPreviewController | undefined
>(undefined);

export function useMessageAttachmentPreview(): MessageAttachmentPreviewController | undefined {
  return React.useContext(MessageAttachmentPreviewContext);
}

export function resolveAttachmentPreviewTrigger(
  attachmentId: string | undefined,
  preferred: HTMLButtonElement | null,
  candidates: Iterable<HTMLButtonElement>,
): HTMLButtonElement | null {
  if (!attachmentId) return null;
  if (preferred?.isConnected && preferred.dataset.attachmentPreviewId === attachmentId) {
    return preferred;
  }
  for (const candidate of candidates) {
    if (candidate.isConnected && candidate.dataset.attachmentPreviewId === attachmentId) {
      return candidate;
    }
  }
  return null;
}

/** Keeps preview state alive while a streamed gallery hands off to persisted history. */
export function MessageAttachmentPreviewProvider({ children }: React.PropsWithChildren) {
  const [session, setSession] = React.useState<PreviewSession | null>(null);
  const [failedImageIds, setFailedImageIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const failedImageIdsRef = React.useRef(failedImageIds);
  React.useLayoutEffect(() => {
    failedImageIdsRef.current = failedImageIds;
  }, [failedImageIds]);
  const previewTriggerRef = React.useRef<HTMLButtonElement | null>(null);
  const previewAttachmentIdRef = React.useRef<string | undefined>(undefined);
  const previewBodyRef = React.useRef<HTMLDivElement | null>(null);

  const validItems = React.useMemo(
    () => (session ? deduplicatePreviewItems(session.items, failedImageIds) : []),
    [failedImageIds, session],
  );
  const activeIndexRaw = session
    ? validItems.findIndex((item) => item.id === session.activeId)
    : -1;
  const currentIndex = activeIndexRaw >= 0 ? activeIndexRaw : 0;
  const preview = validItems[currentIndex] ?? null;
  const previewImageSource =
    preview && !failedImageIds.has(preview.id) ? inlineImageSource(preview) : undefined;
  const previewDocumentSource = preview ? inlineDocumentSource(preview) : undefined;
  const previewSource = previewImageSource ?? previewDocumentSource;
  const hasCarousel = validItems.length > 1;
  const chatId = session?.imageActions?.chatId;

  React.useLayoutEffect(() => {
    if (preview) {
      previewAttachmentIdRef.current = preview.id;
    }
  }, [preview]);

  const stepPreview = React.useCallback((delta: -1 | 1) => {
    setSession((current) => {
      if (!current) return null;
      const available = deduplicatePreviewItems(current.items, failedImageIdsRef.current);
      if (available.length <= 1) return current;
      const currentIdx = Math.max(
        0,
        available.findIndex((item) => item.id === current.activeId),
      );
      const nextIndex = (currentIdx + delta + available.length) % available.length;
      const nextItem = available[nextIndex];
      if (!nextItem) return current;
      return { ...current, items: available, activeId: nextItem.id };
    });
  }, []);

  React.useEffect(() => {
    if (!previewSource || !hasCarousel) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.isComposing ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        event.shiftKey
      ) {
        return;
      }
      if (isEditableKeyboardTarget(event.target)) return;
      const dialogRoot = previewBodyRef.current?.closest("[role='dialog']");
      const activeEl = document.activeElement;
      if (dialogRoot && activeEl && activeEl !== document.body && !dialogRoot.contains(activeEl)) {
        return;
      }
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        stepPreview(-1);
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        stepPreview(1);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [hasCarousel, previewSource, stepPreview]);
  const markDecodeFailed = React.useCallback((attachment: Attachment) => {
    setFailedImageIds((current) => {
      if (current.has(attachment.id)) return current;
      const next = new Set(current);
      next.add(attachment.id);
      return next;
    });
    setSession((current) => {
      if (!current) return null;
      const removedIndex = current.items.findIndex((item) => item.id === attachment.id);
      if (removedIndex === -1) return current;
      const remaining = current.items.filter((item) => item.id !== attachment.id);
      if (remaining.length === 0) return null;
      if (current.activeId !== attachment.id) {
        return { ...current, items: remaining };
      }
      const nextItem = remaining[Math.min(removedIndex, remaining.length - 1)];
      return nextItem ? { ...current, items: remaining, activeId: nextItem.id } : null;
    });
  }, []);

  const controller = React.useMemo<MessageAttachmentPreviewController>(
    () => ({
      failedImageIds,
      openPreview: (attachment, trigger, gallery, imageActions) => {
        const failed = failedImageIdsRef.current;
        const sourceItems =
          gallery && gallery.length > 0 && gallery.some((item) => item.id === attachment.id)
            ? gallery
            : [attachment];
        const items = deduplicatePreviewItems(sourceItems, failed);
        if (items.length === 0) return;
        const target = items.find((item) => item.id === attachment.id) ?? items[0];
        previewTriggerRef.current = trigger;
        previewAttachmentIdRef.current = target.id;
        setSession({ items, activeId: target.id, imageActions });
      },
      markDecodeFailed,
    }),
    [failedImageIds, markDecodeFailed],
  );
  const returnFocus = React.useCallback(() => {
    const candidates: Iterable<HTMLButtonElement> =
      typeof document === "undefined"
        ? []
        : document.querySelectorAll<HTMLButtonElement>("[data-attachment-preview-id]");
    return resolveAttachmentPreviewTrigger(
      previewAttachmentIdRef.current,
      previewTriggerRef.current,
      candidates,
    );
  }, []);

  const description = preview
    ? hasCarousel
      ? `${currentIndex + 1} of ${validItems.length} · ${fileSize(preview.size)}`
      : fileSize(preview.size)
    : undefined;

  return (
    <MessageAttachmentPreviewContext.Provider value={controller}>
      {children}
      <Dialog
        open={Boolean(previewSource)}
        onOpenChange={(open) => {
          if (!open) setSession(null);
        }}
        title={preview?.name ?? "Image preview"}
        description={description}
        confirmHidden
        size="full"
        returnFocus={returnFocus}
      >
        {previewImageSource && preview ? (
          // Natural size up to the viewport: a small image is never upscaled.
          <div
            ref={previewBodyRef}
            className="relative flex size-full min-h-0 min-w-0 flex-col items-center justify-center gap-3"
          >
            {hasCarousel ? (
              <span className="sr-only" role="status" aria-live="polite">
                {`${currentIndex + 1} of ${validItems.length}: ${preview.name}`}
              </span>
            ) : null}
            <div className="relative flex min-h-0 w-full flex-1 items-center justify-center">
              {hasCarousel ? (
                <Button
                  variant="filled"
                  size="small"
                  iconOnly
                  aria-label="Previous image"
                  title="Previous image (←)"
                  className="absolute left-2 z-10"
                  onClick={() => stepPreview(-1)}
                >
                  <ChevronLeft aria-hidden="true" className="size-4" />
                </Button>
              ) : null}
              <img
                key={preview.id}
                src={previewImageSource}
                alt={preview.name}
                data-attachment-full-view=""
                onError={() => markDecodeFailed(preview)}
                className="block h-auto max-h-full w-auto max-w-full rounded-card object-contain"
              />
              {hasCarousel ? (
                <Button
                  variant="filled"
                  size="small"
                  iconOnly
                  aria-label="Next image"
                  title="Next image (→)"
                  className="absolute right-2 z-10"
                  onClick={() => stepPreview(1)}
                >
                  <ChevronRight aria-hidden="true" className="size-4" />
                </Button>
              ) : null}
            </div>
            {chatId ? (
              <div className="flex shrink-0 items-center gap-2">
                <Button
                  variant="filled"
                  size="small"
                  onClick={() => void copyImage(chatId, preview)}
                >
                  <Copy aria-hidden="true" className="size-3.5" />
                  Copy
                </Button>
                <Button
                  variant="filled"
                  size="small"
                  onClick={() => void saveImageToDownloads(chatId, preview)}
                >
                  <Download aria-hidden="true" className="size-3.5" />
                  Save to Downloads
                </Button>
              </div>
            ) : null}
          </div>
        ) : previewDocumentSource ? (
          <iframe
            src={previewDocumentSource}
            title={preview?.name ?? "PDF preview"}
            data-attachment-document-view=""
            className="size-full min-h-[70vh] rounded-card border-0 bg-canvas"
          />
        ) : null}
      </Dialog>
    </MessageAttachmentPreviewContext.Provider>
  );
}

export function partitionMessageAttachments(
  attachments: readonly Attachment[],
  failedImageIds: ReadonlySet<string> = EMPTY_FAILED_IMAGE_IDS,
): {
  images: Array<{ attachment: Attachment; source: string }>;
  files: Attachment[];
} {
  const images: Array<{ attachment: Attachment; source: string }> = [];
  const files: Attachment[] = [];
  for (const attachment of withoutGrabbedElementThumbnails(attachments)) {
    const source = failedImageIds.has(attachment.id) ? undefined : inlineImageSource(attachment);
    if (source) images.push({ attachment, source });
    else files.push(attachment);
  }
  return { images, files };
}

/** Chat-scoped actions for stored images (Save to Downloads, Copy image). */
export interface MessageImageActions {
  chatId: string;
}

export function MessageAttachments({
  attachments,
  role,
  imageActions,
}: {
  attachments: readonly Attachment[];
  role: "user" | "assistant";
  /** Present for a settled assistant response whose images are stored in the chat. */
  imageActions?: MessageImageActions;
}) {
  const controller = React.useContext(MessageAttachmentPreviewContext);
  const visible = React.useMemo(() => withoutGrabbedElementThumbnails(attachments), [attachments]);
  if (visible.length === 0) return null;
  const content = (
    <MessageAttachmentsContent attachments={visible} role={role} imageActions={imageActions} />
  );
  if (!controller)
    return <MessageAttachmentPreviewProvider>{content}</MessageAttachmentPreviewProvider>;
  return content;
}

async function saveImageToDownloads(chatId: string, attachment: Attachment): Promise<void> {
  try {
    const saved = await chatsApi.saveImageToDownloads(chatId, attachment.id);
    toast("Saved to Downloads", {
      action: {
        label: "Show in Finder",
        onClick: () => void chatsApi.showSavedImage(saved.path).catch(() => undefined),
      },
    });
  } catch (error) {
    toast.error(error instanceof Error ? error.message : "Aiden couldn't save the image.");
  }
}

async function copyImage(chatId: string, attachment: Attachment): Promise<void> {
  try {
    await chatsApi.copyImage(chatId, attachment.id);
    toast("Image copied");
  } catch (error) {
    toast.error(error instanceof Error ? error.message : "Aiden couldn't copy the image.");
  }
}

/** A quiet icon action under an assistant image; shown on hover or keyboard focus, like the reply's actions. */
function ImageCaptionAction({
  label,
  onClick,
  children,
}: {
  label: string;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <Button
      size="small"
      variant="transparent"
      iconOnly
      aria-label={label}
      title={label}
      className="text-tertiary opacity-0 transition-[opacity,background-color] hover:text-secondary group-hover/assistant-image:opacity-100 group-focus-within/assistant-image:opacity-100 focus-visible:opacity-100 motion-reduce:transition-none"
      onClick={onClick}
    >
      {children}
    </Button>
  );
}

/**
 * An assistant image stands alone at the start of the column, message-sized
 * like a photo in Messages: its natural shape within 22.5rem by 20rem (the
 * Lens placeholder's box). Its name and icon actions sit in a caption row
 * below, never wider than the image. Nothing overlays the image; right-click
 * offers the same actions, and Expand opens it full size.
 */
function AssistantImage({
  attachment,
  source,
  gallery,
  imageActions,
}: {
  attachment: Attachment;
  source: string;
  gallery?: readonly Attachment[];
  imageActions?: MessageImageActions;
}) {
  const controller = React.useContext(MessageAttachmentPreviewContext)!;
  const triggerRef = React.useRef<HTMLButtonElement>(null);
  const open = () => {
    if (triggerRef.current) {
      controller.openPreview(attachment, triggerRef.current, gallery, imageActions);
    }
  };
  const chatId = imageActions?.chatId;
  // Reserve the box from the header so a long history never shifts as images
  // decode lazily: natural size, at most the column width, 22.5rem wide and
  // 20rem tall.
  const size = React.useMemo(() => attachmentPixelSize(attachment), [attachment]);
  const box: React.CSSProperties | undefined = size
    ? {
        width: `min(100%, ${size.width}px, 22.5rem, calc(20rem * ${size.width / size.height}))`,
        aspectRatio: `${size.width} / ${size.height}`,
      }
    : undefined;
  return (
    <figure
      className="group/assistant-image m-0 flex w-fit min-w-[min(100%,9rem)] max-w-[min(100%,22.5rem)] flex-col"
      data-assistant-image={attachment.id}
    >
      <ContextMenu>
        <ContextMenuTrigger asChild>
          <button
            ref={triggerRef}
            type="button"
            data-attachment-preview-id={attachment.id}
            aria-label={`Open ${attachment.name} preview`}
            className={cn(
              "block max-w-full overflow-hidden rounded-card text-left outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring",
              size ? "bg-control" : "w-fit min-h-24 min-w-24",
            )}
            style={box}
            onClick={open}
          >
            <img
              src={source}
              alt={attachment.name}
              loading="lazy"
              decoding="async"
              width={size?.width}
              height={size?.height}
              onError={() => controller.markDecodeFailed(attachment)}
              className={
                size
                  ? "block size-full object-contain"
                  : "block h-auto max-h-[20rem] w-auto max-w-full"
              }
            />
          </button>
        </ContextMenuTrigger>
        <ContextMenuContent>
          {chatId ? (
            <>
              <ContextMenuItem onSelect={() => void saveImageToDownloads(chatId, attachment)}>
                Save to Downloads
              </ContextMenuItem>
              <ContextMenuItem onSelect={() => void copyImage(chatId, attachment)}>
                Copy image
              </ContextMenuItem>
            </>
          ) : null}
          <ContextMenuItem onSelect={open}>Open full view</ContextMenuItem>
        </ContextMenuContent>
      </ContextMenu>
      {/* Sized to the figure (w-0 min-w-full), so the caption never widens it; a
          tiny image still gets a 9rem figure, room for its name and actions. */}
      <figcaption className="mt-1 flex w-0 min-w-full items-center gap-0.5 pl-1">
        <span className="min-w-0 flex-1 truncate text-mini text-tertiary">
          {attachment.name} · {fileSize(attachment.size)}
        </span>
        <ImageCaptionAction label="Expand" onClick={open}>
          <Expand aria-hidden="true" className="size-3.5" />
        </ImageCaptionAction>
        {chatId ? (
          <>
            <ImageCaptionAction label="Copy" onClick={() => void copyImage(chatId, attachment)}>
              <Copy aria-hidden="true" className="size-3.5" />
            </ImageCaptionAction>
            <ImageCaptionAction
              label="Save"
              onClick={() => void saveImageToDownloads(chatId, attachment)}
            >
              <Download aria-hidden="true" className="size-3.5" />
            </ImageCaptionAction>
          </>
        ) : null}
      </figcaption>
    </figure>
  );
}

function MessageAttachmentsContent({
  attachments,
  role,
  imageActions,
}: {
  attachments: readonly Attachment[];
  role: "user" | "assistant";
  imageActions?: MessageImageActions;
}) {
  const controller = React.useContext(MessageAttachmentPreviewContext);
  if (!controller) throw new Error("Message attachment preview context is unavailable.");
  const { failedImageIds, markDecodeFailed, openPreview } = controller;
  const { images, files } = React.useMemo(
    () => partitionMessageAttachments(attachments, failedImageIds),
    [attachments, failedImageIds],
  );
  const galleryAttachments = React.useMemo(() => images.map((entry) => entry.attachment), [images]);

  return (
    <div
      className={cn(
        "flex max-w-full flex-col gap-2",
        role === "user" ? "items-end" : "items-start",
      )}
      data-message-attachments={role}
    >
      {images.length && role === "assistant" ? (
        <div className="flex max-w-full flex-col gap-3">
          {images.map(({ attachment, source }) => (
            <AssistantImage
              key={attachment.id}
              attachment={attachment}
              source={source}
              gallery={galleryAttachments}
              imageActions={imageActions}
            />
          ))}
        </div>
      ) : null}
      {images.length && role === "user" ? (
        <div className="grid max-w-full grid-cols-1 gap-2">
          {images.map(({ attachment, source }) => {
            return (
              <figure key={attachment.id} className="min-w-0">
                <button
                  type="button"
                  data-attachment-preview-id={attachment.id}
                  aria-label={`Open ${attachment.name} preview`}
                  className="group/image relative block max-w-full overflow-hidden rounded-xl bg-control text-left outline-none transition-colors hover:bg-control-hover motion-reduce:transition-none"
                  onClick={(event) => {
                    openPreview(attachment, event.currentTarget, galleryAttachments);
                  }}
                >
                  <img
                    src={source}
                    alt={attachment.name}
                    loading="lazy"
                    decoding="async"
                    onError={() => markDecodeFailed(attachment)}
                    className="block max-h-40 max-w-full object-contain"
                  />
                  <span className="absolute right-2 top-2 grid size-7 place-items-center rounded-full bg-popover/90 text-secondary opacity-0 shadow-popover transition-opacity group-hover/image:opacity-100 group-focus-visible/image:opacity-100 motion-reduce:transition-none">
                    <Maximize2 aria-hidden="true" className="size-3.5" />
                  </span>
                </button>
              </figure>
            );
          })}
        </div>
      ) : null}
      {files.length ? (
        <div className={cn("flex flex-wrap gap-2", role === "user" && "justify-end")}>
          {files.map((attachment) => (
            <AttachmentCard
              key={attachment.id}
              attachment={attachment}
              onOpenDocument={openPreview}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}
