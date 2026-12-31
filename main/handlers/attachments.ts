// Reading user-attached files.

import * as fs from "node:fs/promises";
import { BrowserWindow, createTrustedIpc, dialog } from "../platform.js";
import { quadArgs, tripleArgs } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { ATTACHMENT_IPC_GROUP } from "./core-lazy-groups.js";
import {
  attachmentIngestionRepresentationBytes,
  AttachmentIngestionAdmission,
  materializeClipboardAttachments,
  readPickedAttachments,
  stageClipboardAttachmentsToTemp,
  validateClipboardAttachmentPayload,
} from "../services/attachments.js";
import {
  MAX_ATTACHMENT_INLINE_BYTES,
  MAX_ATTACHMENTS_PER_MESSAGE,
} from "../../renderer/shared/attachment-contract.js";
import {
  rendererDocumentOwner,
  type RendererDocumentOwner,
} from "../services/renderer-document-owner.js";

const attachmentIngestionAdmission = new AttachmentIngestionAdmission();

async function runOwnedAttachmentIngestion<T>(
  owner: RendererDocumentOwner,
  attachmentCount: number,
  representationBytes: number,
  operation: (isActive: () => boolean) => T | Promise<T>,
  onDiscard?: (result: T) => void | Promise<void>,
): Promise<T> {
  const lease = attachmentIngestionAdmission.acquire(
    owner.documentId,
    attachmentCount,
    representationBytes,
  );
  const isActive = (): boolean => lease.isActive() && !owner.isDestroyed();
  let removeOwnerInvalidation = (): void => undefined;
  try {
    removeOwnerInvalidation = owner.onInvalidated(lease.cancel);
    if (!isActive()) throw new Error("The renderer document is no longer active.");
    const result = await operation(isActive);
    // Keep accounting through one main-loop turn so simultaneous invoke bursts
    // cannot each materialize an unaccounted Base64 result before delivery.
    await new Promise<void>((resolve) => setImmediate(resolve));
    if (!isActive()) {
      await onDiscard?.(result);
      throw new Error("The renderer document is no longer active.");
    }
    return result;
  } finally {
    removeOwnerInvalidation();
    lease.release();
  }
}

const identity = (value: unknown) => value;

export function registerAttachmentHandlers(): void {
  let pickerActive = false;
  bindTrustedIpcGroup(ATTACHMENT_IPC_GROUP, createTrustedIpc(), {
    "attachments:pickAndRead": {
      decode: tripleArgs(
        (remainingSlots) => {
          if (
            typeof remainingSlots !== "number" ||
            !Number.isSafeInteger(remainingSlots) ||
            remainingSlots < 1 ||
            remainingSlots > MAX_ATTACHMENTS_PER_MESSAGE
          ) {
            throw new Error("Invalid attachment picker request.");
          }
          return remainingSlots;
        },
        (includeImages) => {
          if (typeof includeImages !== "boolean") {
            throw new Error("Invalid attachment picker request.");
          }
          return includeImages;
        },
        (remainingInlineBytes) => {
          if (
            typeof remainingInlineBytes !== "number" ||
            !Number.isSafeInteger(remainingInlineBytes) ||
            remainingInlineBytes < 1 ||
            remainingInlineBytes > MAX_ATTACHMENT_INLINE_BYTES
          ) {
            throw new Error("Invalid attachment picker request.");
          }
          return remainingInlineBytes;
        },
      ),
      handle: async (event, remainingSlots, includeImages, remainingInlineBytes) => {
        if (pickerActive) throw new Error("Another attachment picker is already open.");

        const owner = rendererDocumentOwner(event, () => new Error("Untrusted attachment picker."));
        const parent = BrowserWindow.fromWebContents(event.sender);
        if (!parent || parent.isDestroyed()) {
          throw new Error("Attachment picker window is unavailable.");
        }

        pickerActive = true;
        try {
          return await runOwnedAttachmentIngestion(
            owner,
            remainingSlots,
            attachmentIngestionRepresentationBytes(remainingInlineBytes, remainingSlots),
            async (isActive) => {
              const result = await dialog.showOpenDialog(parent, {
                properties: ["openFile", "multiSelections"],
              });
              if (!isActive()) throw new Error("The renderer document is no longer active.");
              if (result.canceled || result.filePaths.length === 0) {
                return { attachments: [], skipped: 0 };
              }
              const selectedPaths = result.filePaths.slice(0, Math.min(200, remainingSlots));
              const attachments = await readPickedAttachments(selectedPaths, {
                isActive,
                includeImages,
                maxBatchBytes: remainingInlineBytes,
              });
              return {
                attachments,
                skipped: Math.max(0, result.filePaths.length - selectedPaths.length),
              };
            },
          );
        } finally {
          pickerActive = false;
        }
      },
    },
    "aiden:attachments:dropped-read": {
      decode: quadArgs(
        (value) => {
          if (
            !Array.isArray(value) ||
            value.length === 0 ||
            value.length > MAX_ATTACHMENTS_PER_MESSAGE
          ) {
            throw new Error("Invalid dropped attachment request.");
          }
          const paths = [...new Set(value)].filter(
            (entry): entry is string => typeof entry === "string" && entry.length > 0,
          );
          if (paths.length !== value.length) throw new Error("Invalid dropped attachment request.");
          return paths;
        },
        (remainingSlots) => {
          if (
            typeof remainingSlots !== "number" ||
            !Number.isSafeInteger(remainingSlots) ||
            remainingSlots < 1 ||
            remainingSlots > MAX_ATTACHMENTS_PER_MESSAGE
          ) {
            throw new Error("Invalid dropped attachment request.");
          }
          return remainingSlots;
        },
        (includeImages) => {
          if (typeof includeImages !== "boolean") {
            throw new Error("Invalid dropped attachment request.");
          }
          return includeImages;
        },
        (remainingInlineBytes) => {
          if (
            typeof remainingInlineBytes !== "number" ||
            !Number.isSafeInteger(remainingInlineBytes) ||
            remainingInlineBytes < 1 ||
            remainingInlineBytes > MAX_ATTACHMENT_INLINE_BYTES
          ) {
            throw new Error("Invalid dropped attachment request.");
          }
          return remainingInlineBytes;
        },
      ),
      handle: async (event, paths, remainingSlots, includeImages, remainingInlineBytes) => {
        const owner = rendererDocumentOwner(event, () => new Error("Untrusted attachment drop."));
        const selected = paths.slice(0, remainingSlots);
        if (selected.length === 0) return [];
        return runOwnedAttachmentIngestion(
          owner,
          selected.length,
          attachmentIngestionRepresentationBytes(remainingInlineBytes, selected.length),
          (isActive) =>
            readPickedAttachments(selected, {
              isActive,
              includeImages,
              maxBatchBytes: remainingInlineBytes,
            }),
        );
      },
    },
    "aiden:attachments:clipboard-read": {
      decode: quadArgs(identity, identity, identity, (includeImages) => {
        if (includeImages === undefined) return true;
        if (typeof includeImages !== "boolean") {
          throw new Error("Invalid clipboard image payload.");
        }
        return includeImages;
      }),
      handle: async (event, value, remainingSlots, remainingInlineBytes, includeImages = true) => {
        const owner = rendererDocumentOwner(event, () => new Error("Untrusted clipboard image."));
        const payload = validateClipboardAttachmentPayload(
          value,
          remainingSlots,
          remainingInlineBytes,
        );
        const stagedPaths: string[] = [];
        return runOwnedAttachmentIngestion(
          owner,
          payload.images.length,
          payload.representationBytes,
          (isActive) =>
            includeImages
              ? materializeClipboardAttachments(payload, isActive)
              : stageClipboardAttachmentsToTemp(payload, {
                  isActive,
                  onFileWritten: (filePath) => {
                    stagedPaths.push(filePath);
                  },
                }),
          !includeImages
            ? async () => {
                await Promise.allSettled(stagedPaths.map((filePath) => fs.unlink(filePath)));
              }
            : undefined,
        );
      },
    },
  });
}
