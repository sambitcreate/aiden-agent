import * as React from "react";
import { toast } from "../../components/ui";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { createImagesIpc } from "../../lib/create-images-ipc";
import { SAVE_ALL_MAX_IMAGES, type ImageActionRequest, type ImageActionResponse } from "../../shared/images/ipc-types";
import { actionOutcome, revealLabel, thrownOutcome, type ActionOutcome, type ImageActionOp } from "./viewer-core";

export function useRevealLabel(): string {
  const { platform } = useAppCapabilities();
  return revealLabel(platform === "darwin");
}

async function perform(request: ImageActionRequest): Promise<ImageActionResponse | null> {
  try {
    return await createImagesIpc.imageAction(request);
  } catch {
    return null;
  }
}

function announce(outcome: ActionOutcome, action?: { label: string; onClick: () => void }) {
  if (!outcome) return;
  const options = action ? { action } : undefined;
  if (outcome.kind === "error") toast.error(outcome.text, options);
  else toast(outcome.text, options);
}

export const SEND_IMAGE_TO_CHAT_EVENT = "aiden:send-image-to-chat";

/** Dispatches a typed event picked up by the app shell's Chat composer bridge. */
export function dispatchSendImageToChat(assetId: string): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(new CustomEvent<{ assetId: string }>(SEND_IMAGE_TO_CHAT_EVENT, { detail: { assetId } }));
  toast("Sent image to Chat");
}

export interface ImageActions {
  saveAs(assetId: string): void;
  copy(assetId: string): void;
  reveal(assetId: string): void;
  revealFolder(): void;
  saveAll(assetIds: readonly string[]): void;
  drag(assetId: string): void;
  view(assetId: string): Promise<string | null>;
  deleteImage?(assetId: string): Promise<boolean>;
  deleteImages?(assetIds: readonly string[]): Promise<{ deleted: string[]; failed: number }>;
  sendToChat?(assetId: string): void;
  revealLabel?: string;
}

/**
 * Save, copy, reveal, delete and Send to Chat for generated images, each followed by one toast.
 * Every op names images by asset id; dialogs and paths stay in the main process. Stable identities,
 * so the editor context that carries them does not re-render every node.
 */
export function useImageActions(options: { onSaved?: () => void; onDeleted?: () => void } = {}): ImageActions {
  const onSaved = React.useRef(options.onSaved);
  onSaved.current = options.onSaved;
  const onDeleted = React.useRef(options.onDeleted);
  onDeleted.current = options.onDeleted;
  const label = useRevealLabel();
  const labelRef = React.useRef(label);
  labelRef.current = label;

  return React.useMemo(() => {
    const run = async (op: ImageActionOp, request: ImageActionRequest): Promise<ImageActionResponse | null> => {
      const response = await perform(request);
      const outcome = response ? actionOutcome(op, response) : thrownOutcome(op);
      // A save names what it wrote by an opaque id, so the toast can show it in the file manager,
      // including the folder of a Save All that wrote only some of its images.
      const savedId = outcome?.savedId;
      const showSaved = savedId
        ? { label: labelRef.current, onClick: () => void run("reveal-saved", { op: "reveal-saved", savedId }) }
        : undefined;
      announce(outcome, showSaved);
      // Reveal saves a missing auto-saved copy first, so the saved state may have changed.
      if (response?.ok && op === "reveal") onSaved.current?.();
      if (response?.ok && op === "delete") {
        if (onDeleted.current) onDeleted.current();
        else onSaved.current?.();
      }
      return response;
    };
    return {
      saveAs: (assetId: string) => void run("save-as", { op: "save-as", assetId }),
      copy: (assetId: string) => void run("copy", { op: "copy", assetId }),
      reveal: (assetId: string) => void run("reveal", { op: "reveal", assetId }),
      revealFolder: () => void run("reveal-folder", { op: "reveal-folder" }),
      saveAll: (assetIds: readonly string[]) =>
        void run("save-all", { op: "save-all", assetIds: assetIds.slice(0, SAVE_ALL_MAX_IMAGES) }),
      /** Starts a native drag of the image file; the HTML drag must already be prevented. */
      drag: (assetId: string) => void run("drag", { op: "drag", assetId }),
      /** A document-bound URL for the full-size original, or null when it cannot be had. */
      view: async (assetId: string): Promise<string | null> => {
        const response = await run("view", { op: "view", assetId });
        return response?.ok && response.url ? response.url : null;
      },
      deleteImage: async (assetId: string): Promise<boolean> => {
        const response = await run("delete", { op: "delete", assetId });
        return Boolean(response?.ok);
      },
      deleteImages: async (assetIds: readonly string[]): Promise<{ deleted: string[]; failed: number }> => {
        const unique = Array.from(new Set(assetIds));
        const deleted: string[] = [];
        let failed = 0;
        for (const assetId of unique) {
          const response = await perform({ op: "delete", assetId });
          if (response?.ok) deleted.push(assetId);
          else failed += 1;
        }
        if (deleted.length > 0) {
          if (onDeleted.current) onDeleted.current();
          else onSaved.current?.();
        }
        if (failed === 0 && deleted.length > 0) {
          toast(deleted.length === 1 ? "Deleted 1 image" : `Deleted ${deleted.length} images`);
        } else if (failed > 0 && deleted.length > 0) {
          toast.error(`Deleted ${deleted.length} image${deleted.length === 1 ? "" : "s"}, couldn't delete ${failed}.`);
        } else if (failed > 0) {
          toast.error("Aiden couldn't delete the selected images.");
        }
        return { deleted, failed };
      },
      sendToChat: (assetId: string) => dispatchSendImageToChat(assetId),
      revealLabel: label,
    };
  }, [label]);
}
