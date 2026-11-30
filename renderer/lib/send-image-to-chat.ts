import { createImagesIpc } from "./create-images-ipc";
import type { Attachment } from "./types";
import { isCanonicalRasterImageMimeType } from "../shared/attachment-contract";

export const SEND_IMAGE_TO_CHAT_EVENT = "aiden:send-image-to-chat";

export interface SendImageToChatDetail {
  assetId: string;
  name?: string;
  mimeType?: string;
}

export interface LoadImageAssetDeps {
  imageAction?: typeof createImagesIpc.imageAction;
  fetchImpl?: typeof fetch;
  nextId?: () => string;
}

export interface AttachImageToChatDeps extends LoadImageAssetDeps {
  workspaceId: string | null | undefined;
  openNewChatIn: (
    workspaceId: string,
    initialText?: string,
    options?: { attachments?: readonly Attachment[] },
  ) => Promise<string | undefined>;
}

const MIME_EXTENSIONS: Readonly<Record<string, string>> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/webp": "webp",
  "image/gif": "gif",
};

export function uint8ArrayToBase64(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    const slice = bytes.subarray(offset, offset + chunkSize);
    binary += String.fromCharCode(...slice);
  }
  return globalThis.btoa(binary);
}

export function sniffRasterImageMimeType(bytes: Uint8Array): string | undefined {
  if (
    bytes.length >= 4 &&
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47
  ) {
    return "image/png";
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return "image/jpeg";
  }
  if (
    bytes.length >= 12 &&
    bytes[0] === 0x52 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x46 &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    return "image/webp";
  }
  if (
    bytes.length >= 4 &&
    bytes[0] === 0x47 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x38
  ) {
    return "image/gif";
  }
  return undefined;
}

export function parseSendImageToChatDetail(value: unknown): SendImageToChatDetail | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  if (typeof record.assetId !== "string") return null;
  const assetId = record.assetId.trim();
  if (!assetId) return null;
  const name = typeof record.name === "string" && record.name.trim() ? record.name.trim() : undefined;
  const mimeType =
    typeof record.mimeType === "string" && record.mimeType.trim()
      ? record.mimeType.trim().toLowerCase()
      : undefined;
  return {
    assetId,
    ...(name ? { name } : {}),
    ...(mimeType ? { mimeType } : {}),
  };
}

function normalizeMimeType(candidate: string | null | undefined): string | undefined {
  if (!candidate) return undefined;
  const bare = candidate.split(";")[0]?.trim().toLowerCase();
  if (!bare) return undefined;
  if (bare === "image/jpg") return "image/jpeg";
  return isCanonicalRasterImageMimeType(bare) ? bare : undefined;
}

function buildAttachmentName(detail: SendImageToChatDetail, mimeType: string): string {
  const ext = MIME_EXTENSIONS[mimeType] ?? "png";
  if (detail.name) {
    const cleaned = detail.name.replace(/[/\\]/gu, "-").trim();
    if (cleaned) {
      return /\.[a-z0-9]{1,8}$/iu.test(cleaned) ? cleaned : `${cleaned}.${ext}`;
    }
  }
  return `studio-image-${detail.assetId.slice(0, 8)}.${ext}`;
}

function defaultAttachmentId(assetId: string): string {
  const suffix =
    typeof globalThis.crypto?.randomUUID === "function"
      ? globalThis.crypto.randomUUID().slice(0, 8)
      : Date.now().toString(36);
  return `studio-image-${assetId.slice(0, 12)}-${suffix}`;
}

/**
 * Loads a Create Images asset via `imageWorkflows:image-action` (`op: "read-bytes"`,
 * since `aiden-asset:` disables the Fetch API) and packages its bytes as a chat
 * composer `Attachment`.
 */
export async function loadImageAssetAsAttachment(
  detail: SendImageToChatDetail,
  deps: LoadImageAssetDeps = {},
): Promise<Attachment> {
  const imageAction = deps.imageAction ?? createImagesIpc.imageAction;

  let bytes: Uint8Array;
  let reportedMimeType: string | null | undefined;
  if (deps.fetchImpl) {
    const viewed = await imageAction({ op: "view", assetId: detail.assetId });
    if (!viewed.ok || !viewed.url) {
      throw new Error(
        viewed.ok
          ? "Aiden couldn't open that image for chat."
          : viewed.message ?? "Aiden couldn't load that image.",
      );
    }
    const response = await deps.fetchImpl(viewed.url);
    if (!response.ok) {
      throw new Error("Aiden couldn't read the image bytes.");
    }
    bytes = new Uint8Array(await response.arrayBuffer());
    reportedMimeType = response.headers?.get("content-type");
  } else {
    const loaded = await imageAction({ op: "read-bytes", assetId: detail.assetId });
    if (!loaded.ok || !loaded.bytes) {
      throw new Error(
        loaded.ok
          ? "Aiden couldn't open that image for chat."
          : loaded.message ?? "Aiden couldn't load that image.",
      );
    }
    bytes = loaded.bytes;
    reportedMimeType = loaded.mimeType;
  }

  if (bytes.byteLength === 0) {
    throw new Error("The selected image is empty.");
  }

  const mimeType =
    sniffRasterImageMimeType(bytes) ??
    normalizeMimeType(reportedMimeType) ??
    normalizeMimeType(detail.mimeType) ??
    "image/png";

  return {
    id: deps.nextId ? deps.nextId() : defaultAttachmentId(detail.assetId),
    name: buildAttachmentName(detail, mimeType),
    mimeType,
    size: bytes.byteLength,
    kind: "image",
    data: uint8ArrayToBase64(bytes),
  };
}

/**
 * Loads a Create Images asset and opens a chat draft with the image attached
 * to the composer.
 */
export async function attachImageAssetToChat(
  detail: SendImageToChatDetail,
  deps: AttachImageToChatDeps,
): Promise<string | undefined> {
  const attachment = await loadImageAssetAsAttachment(detail, deps);
  const targetWorkspaceId = deps.workspaceId || "default";
  return deps.openNewChatIn(targetWorkspaceId, undefined, { attachments: [attachment] });
}

export function dispatchSendImageToChat(
  detail: SendImageToChatDetail,
  target: EventTarget = window,
): void {
  target.dispatchEvent(new CustomEvent<SendImageToChatDetail>(SEND_IMAGE_TO_CHAT_EVENT, { detail }));
}

export function subscribeSendImageToChat(
  handler: (detail: SendImageToChatDetail) => void,
  target: EventTarget = window,
): () => void {
  const listener: EventListener = (event) => {
    const detail = parseSendImageToChatDetail((event as CustomEvent<unknown>).detail);
    if (detail) handler(detail);
  };
  target.addEventListener(SEND_IMAGE_TO_CHAT_EVENT, listener);
  return () => target.removeEventListener(SEND_IMAGE_TO_CHAT_EVENT, listener);
}
