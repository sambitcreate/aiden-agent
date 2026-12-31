import { createHash } from "node:crypto";
import type { AidenUiNodeV1, ChatUiVisualV1 } from "../../renderer/shared/aiden-ui/types.js";
import { MAX_ATTACHMENT_INLINE_BYTES } from "../../renderer/shared/attachment-contract.js";
import {
  VISUAL_SNAPSHOT_ID_PREFIX,
  withoutVisualSnapshots,
} from "../../renderer/shared/visual-snapshots.js";
import type { Attachment } from "./types.js";

/**
 * The Electron-free half of visual snapshots: a serial queue with a per-visual
 * timeout and per-chat cancellation, plus the reserved attachment shape. The
 * capture itself (a hidden window) is injected, so this is unit-testable.
 */

export type SnapshotVisual =
  | { kind: "html"; visualId: string; title: string; layout?: "wide" }
  | {
      kind: "ui";
      visualId: string;
      title: string;
      layout?: "wide";
      visual: ChatUiVisualV1;
      /** The message images this visual shows (see `visualSnapshotImages`). */
      attachments?: readonly Attachment[];
    };

const SNAPSHOT_IMAGE_MIME_TYPE = /^image\/(png|jpeg|gif|webp)$/u;

/**
 * Wait `ms`, or reject as soon as `signal` aborts. Each settle path removes the
 * other, so a long capture's many short waits never pile abort listeners onto
 * its signal, and an already-aborted signal rejects at once.
 */
export function abortableSleep(ms: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.reject(new Error("Snapshot cancelled."));
  return new Promise((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      reject(new Error("Snapshot cancelled."));
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

/**
 * The attachment ids a visual's `<Image>` nodes name literally. Returns `null`
 * when any `<Image>` takes its id from an expression (concatenation, data, or an
 * `<Each>` local): only the desktop's own evaluation can resolve those.
 */
function literalImageReferences(tree: AidenUiNodeV1): Set<string> | null {
  const ids = new Set<string>();
  const pending: AidenUiNodeV1[] = [tree];
  while (pending.length > 0) {
    const node = pending.pop()!;
    if (node.t === "Image") {
      const value = node.p?.attachment;
      if (value !== undefined) {
        if (!("op" in value) || value.op !== "lit" || typeof value.v !== "string") return null;
        ids.add(value.v);
      }
    }
    for (const child of node.c ?? []) pending.push(child);
  }
  return ids;
}

/**
 * The message images a native visual can show, in message order: image
 * attachments within the message's inline attachment limit that the visual can
 * reference. A visual whose `<Image>` ids are all literals gets exactly those
 * images; a visual with any computed id gets every eligible image, so the
 * capture resolves the same ids the desktop does. Snapshot pictures and
 * non-raster or data-less attachments are never included.
 */
export function visualSnapshotImages(
  visual: ChatUiVisualV1,
  attachments: readonly Attachment[] | undefined,
): Attachment[] {
  const referenced = literalImageReferences(visual.tree);
  const images: Attachment[] = [];
  let bytes = 0;
  for (const attachment of withoutVisualSnapshots(attachments ?? [])) {
    if (
      attachment.kind !== "image" ||
      !attachment.data ||
      !SNAPSHOT_IMAGE_MIME_TYPE.test(attachment.mimeType)
    )
      continue;
    if (referenced && !referenced.has(attachment.id)) continue;
    if (bytes + attachment.size > MAX_ATTACHMENT_INLINE_BYTES) continue;
    bytes += attachment.size;
    images.push(attachment);
  }
  return images;
}

export interface VisualSnapshotJob {
  chatId: string;
  messageId: string;
  visuals: SnapshotVisual[];
}

/** What a capture is for: a stored snapshot, or a preview the model asked for. */
export interface VisualCaptureContext {
  chatId: string;
  /** A preview for the model: drawn at 1x and reporting the guest's script errors. */
  preview?: boolean;
}

export interface CapturedImage {
  bytes: Buffer;
  mimeType: "image/png" | "image/jpeg";
  /** The visual's measured content height in CSS pixels, clamped as the chat clamps it. */
  height?: number;
  /** Errors the visual's own page reported while it drew (previews only). */
  errors?: readonly string[];
}

/** One visual drawn now for the model to check (`preview_visual`). */
export interface VisualPreviewJob {
  chatId: string;
  visual: SnapshotVisual;
}

export type VisualPreviewOutcome =
  | { status: "captured"; image: CapturedImage }
  /**
   * The visual did not settle (or its window did not paint) within the
   * timeout; `queued` when the capture window stayed busy past the deadline.
   */
  | { status: "timeout"; timeoutMs: number; queued?: true }
  | { status: "failed"; message: string }
  /** No capture window here (no desktop session), or the chat or app went away first. */
  | { status: "unavailable" }
  | { status: "cancelled" };

export interface CapturedSnapshot extends CapturedImage {
  visualId: string;
  title: string;
}

export const VISUAL_SNAPSHOT_TIMEOUT_MS = 6000;
/** A preview may take a little longer: the model is waiting on it, not a phone. */
export const VISUAL_PREVIEW_TIMEOUT_MS = 8000;
/**
 * The most a preview takes from the call, waiting included: at most one
 * snapshot capture already drawing runs ahead of it, then its own capture.
 */
export const VISUAL_PREVIEW_DEADLINE_MS = VISUAL_SNAPSHOT_TIMEOUT_MS + VISUAL_PREVIEW_TIMEOUT_MS;

export function visualSnapshotAttachmentId(
  chatId: string,
  messageId: string,
  visualId: string,
): string {
  const digest = createHash("sha256")
    .update(chatId)
    .update("\0")
    .update(messageId)
    .update("\0")
    .update(visualId)
    .digest("hex");
  return `${VISUAL_SNAPSHOT_ID_PREFIX}${digest}`;
}

export function snapshotAttachment(
  chatId: string,
  messageId: string,
  snapshot: CapturedSnapshot,
): Attachment {
  const safe = Array.from(snapshot.title)
    .filter((character) => character.charCodeAt(0) >= 32 && !'\\/:*?"<>|'.includes(character))
    .join("");
  const base = safe.replace(/\s+/gu, " ").trim().slice(0, 100) || "Visual";
  return {
    id: visualSnapshotAttachmentId(chatId, messageId, snapshot.visualId),
    name: `${base}.${snapshot.mimeType === "image/png" ? "png" : "jpg"}`,
    mimeType: snapshot.mimeType,
    kind: "image",
    size: snapshot.bytes.length,
    data: snapshot.bytes.toString("base64"),
  };
}

export interface VisualSnapshotQueueOptions {
  capture: (
    visual: SnapshotVisual,
    signal: AbortSignal,
    context: VisualCaptureContext,
  ) => Promise<CapturedImage | null>;
  store: (chatId: string, messageId: string, snapshots: CapturedSnapshot[]) => Promise<unknown>;
  timeoutMs?: number;
  previewTimeoutMs?: number;
  /** A preview's whole time from the call, waiting for the window included. */
  previewDeadlineMs?: number;
  onError?: (error: unknown) => void;
}

interface PreviewEntry {
  job: VisualPreviewJob;
  signal?: AbortSignal;
  /** Date.now() past which the preview answers "timeout" instead of drawing. */
  deadline: number;
  settle: (outcome: VisualPreviewOutcome) => void;
}

function captureErrorMessage(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error);
  return message.slice(0, 300) || "The capture failed.";
}

export function createVisualSnapshotQueue(options: VisualSnapshotQueueOptions) {
  const timeoutMs = options.timeoutMs ?? VISUAL_SNAPSHOT_TIMEOUT_MS;
  const previewTimeoutMs = options.previewTimeoutMs ?? VISUAL_PREVIEW_TIMEOUT_MS;
  const previewDeadlineMs = options.previewDeadlineMs ?? VISUAL_PREVIEW_DEADLINE_MS;
  /** Previews the model waits on; each runs before the next snapshot capture. */
  const previews: PreviewEntry[] = [];
  const snapshots: VisualSnapshotJob[] = [];
  const cancelledChats = new Set<string>();
  let running: Promise<void> | null = null;
  let disposed = false;
  let current: { chatId: string; abort: AbortController } | null = null;

  /**
   * One capture under its timeout. `outer` (a waiting tool call) can abandon
   * it ("cancelled"); a chat deletion or shutdown abandons it as "unavailable".
   */
  const captureOne = async (
    context: VisualCaptureContext,
    visual: SnapshotVisual,
    limitMs: number,
    outer?: AbortSignal,
  ): Promise<VisualPreviewOutcome> => {
    const abort = new AbortController();
    current = { chatId: context.chatId, abort };
    let timer: ReturnType<typeof setTimeout> | undefined;
    const onOuterAbort = () => abort.abort();
    outer?.addEventListener("abort", onOuterAbort, { once: true });
    const abandoned = (): VisualPreviewOutcome =>
      outer?.aborted ? { status: "cancelled" } : { status: "unavailable" };
    try {
      return await Promise.race([
        options
          .capture(visual, abort.signal, context)
          .then(
            (image): VisualPreviewOutcome =>
              image
                ? { status: "captured", image }
                : abort.signal.aborted
                  ? abandoned()
                  : { status: "failed", message: "The visual drew nothing to capture." },
          ),
        new Promise<VisualPreviewOutcome>((resolve) => {
          timer = setTimeout(() => {
            abort.abort();
            resolve({ status: "timeout", timeoutMs: limitMs });
          }, limitMs);
        }),
      ]);
    } catch (error) {
      if (abort.signal.aborted) return abandoned();
      options.onError?.(error);
      return { status: "failed", message: captureErrorMessage(error) };
    } finally {
      if (timer) clearTimeout(timer);
      outer?.removeEventListener("abort", onOuterAbort);
      current = null;
    }
  };

  const runPreview = async (entry: PreviewEntry) => {
    if (entry.signal?.aborted) return entry.settle({ status: "cancelled" });
    if (cancelledChats.has(entry.job.chatId)) return entry.settle({ status: "unavailable" });
    const remaining = entry.deadline - Date.now();
    if (remaining <= 0) {
      return entry.settle({ status: "timeout", timeoutMs: previewDeadlineMs, queued: true });
    }
    entry.settle(
      await captureOne(
        { chatId: entry.job.chatId, preview: true },
        entry.job.visual,
        Math.min(previewTimeoutMs, remaining),
        entry.signal,
      ),
    );
  };

  /** Runs every preview waiting now, so none waits behind more than one capture. */
  const runWaitingPreviews = async () => {
    while (previews.length > 0 && !disposed) await runPreview(previews.shift()!);
  };

  const runSnapshots = async (job: VisualSnapshotJob) => {
    if (cancelledChats.has(job.chatId)) return;
    const captured: CapturedSnapshot[] = [];
    for (const visual of job.visuals) {
      await runWaitingPreviews();
      if (disposed || cancelledChats.has(job.chatId)) break;
      const outcome = await captureOne({ chatId: job.chatId }, visual, timeoutMs);
      if (outcome.status === "captured") {
        const { bytes, mimeType } = outcome.image;
        captured.push({ bytes, mimeType, visualId: visual.visualId, title: visual.title });
      }
    }
    if (disposed || cancelledChats.has(job.chatId) || captured.length === 0) return;
    try {
      await options.store(job.chatId, job.messageId, captured);
    } catch (error) {
      options.onError?.(error);
    }
  };

  const drain = async () => {
    while (!disposed && (previews.length > 0 || snapshots.length > 0)) {
      await runWaitingPreviews();
      const job = snapshots.shift();
      if (job) await runSnapshots(job);
    }
  };

  const kick = () => {
    if (running) return;
    running = drain().finally(() => {
      running = null;
      // A chat cancelled while idle has nothing left to protect.
      if (previews.length === 0 && snapshots.length === 0) cancelledChats.clear();
      else kick();
    });
  };

  /** Answers waiting previews that will never run. */
  const dropPreviews = (matches: (job: VisualPreviewJob) => boolean) => {
    for (let index = previews.length - 1; index >= 0; index -= 1) {
      const entry = previews[index]!;
      if (matches(entry.job)) {
        previews.splice(index, 1);
        entry.settle({ status: "unavailable" });
      }
    }
  };

  return {
    enqueue(job: VisualSnapshotJob): void {
      if (disposed || job.visuals.length === 0) return;
      cancelledChats.delete(job.chatId);
      snapshots.push(job);
      kick();
    },
    /**
     * Draws one visual now for the model. It runs before the next snapshot
     * capture (a snapshot already drawing finishes first), shares their window
     * one capture at a time, and answers "timeout" once its deadline passes,
     * waiting included.
     */
    preview(job: VisualPreviewJob, signal?: AbortSignal): Promise<VisualPreviewOutcome> {
      if (disposed) return Promise.resolve({ status: "unavailable" });
      if (signal?.aborted) return Promise.resolve({ status: "cancelled" });
      // A deleted chat stays cancelled: a preview never revives its snapshots.
      if (cancelledChats.has(job.chatId)) return Promise.resolve({ status: "unavailable" });
      return new Promise((resolve) => {
        let settled = false;
        const leave = (outcome: VisualPreviewOutcome) => {
          const index = previews.indexOf(entry);
          if (index < 0) return;
          previews.splice(index, 1);
          entry.settle(outcome);
        };
        // Cancelled, or out of time, while it waits its turn: it leaves the queue at once.
        const onAbort = () => leave({ status: "cancelled" });
        const waitTimer = setTimeout(
          () => leave({ status: "timeout", timeoutMs: previewDeadlineMs, queued: true }),
          previewDeadlineMs,
        );
        const entry: PreviewEntry = {
          job,
          ...(signal ? { signal } : {}),
          deadline: Date.now() + previewDeadlineMs,
          settle: (outcome) => {
            if (settled) return;
            settled = true;
            clearTimeout(waitTimer);
            signal?.removeEventListener("abort", onAbort);
            resolve(outcome);
          },
        };
        signal?.addEventListener("abort", onAbort, { once: true });
        previews.push(entry);
        kick();
      });
    },
    /** The chat was deleted: drop its work and abandon its in-flight capture. */
    cancelChat(chatId: string): void {
      cancelledChats.add(chatId);
      dropPreviews((job) => job.chatId === chatId);
      for (let index = snapshots.length - 1; index >= 0; index -= 1) {
        if (snapshots[index]!.chatId === chatId) snapshots.splice(index, 1);
      }
      if (current?.chatId === chatId) current.abort.abort();
    },
    dispose(): void {
      disposed = true;
      dropPreviews(() => true);
      snapshots.length = 0;
      current?.abort.abort();
    },
    /** Resolves when the queue has nothing left to do (tests and shutdown). */
    async idle(): Promise<void> {
      while (running) await running;
    },
  };
}
