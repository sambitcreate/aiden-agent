import type { Api, ImageContent, Message, Model, TextContent } from "@earendil-works/pi-ai";
import { SkillInvocationError } from "../../renderer/shared/slash-commands.js";
import type { ChatMessage, ChatStartParams } from "./types.js";
import { visionAttachmentAlias } from "./vision-attachment-reference.js";
import { withoutVisualSnapshots } from "../../renderer/shared/visual-snapshots.js";
import {
  formatGrabbedElementsForPrompt,
  withoutGrabbedElementThumbnails,
  type GrabbedElementContextV1,
} from "../../renderer/shared/browser-element-grab.js";
import { DEFAULT_MAX_PDF_TEXT_CHARS, extractPdfTextFromBase64ForPrompt } from "./pdf-extract.js";

const MAX_REMEMBERED_PDF_FILENAMES = 256;
const rememberedPdfFilenames = new Map<string, string>();

function pdfDataKey(base64: string): string {
  if (base64.length <= 160) return base64;
  return `${base64.length}:${base64.slice(0, 80)}:${base64.slice(-80)}`;
}

/** Remember a PDF attachment's filename by its base64 fingerprint for payload/fallback rehydration. */
export function rememberPdfFilename(base64: string, filename: string): void {
  const key = pdfDataKey(base64);
  rememberedPdfFilenames.delete(key);
  rememberedPdfFilenames.set(key, filename);
  while (rememberedPdfFilenames.size > MAX_REMEMBERED_PDF_FILENAMES) {
    rememberedPdfFilenames.delete(rememberedPdfFilenames.keys().next().value!);
  }
}

/** Look up the remembered filename for a base64-encoded PDF part, if any. */
export function lookupPdfFilename(base64: string): string | undefined {
  return rememberedPdfFilenames.get(pdfDataKey(base64));
}

const ZERO_USAGE = {
  input: 0,
  output: 0,
  cacheRead: 0,
  cacheWrite: 0,
  totalTokens: 0,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
};

function userMessage(
  content: string,
  attachments: ChatStartParams["messages"][number]["attachments"],
  supportsImages: boolean,
  timestamp: number,
  contentFirst = false,
  includeTextAttachments = true,
  grabbedElements?: readonly GrabbedElementContextV1[],
  includeGrabbedElements = true,
  supportsPdf = false,
): Message {
  const hasGrabbedText = includeGrabbedElements && Boolean(grabbedElements?.length);
  if (!attachments?.length && !hasGrabbedText) return { role: "user", content, timestamp };
  const attachmentList = attachments ?? [];
  const nonGrabAttachments = withoutGrabbedElementThumbnails(attachmentList);
  const parts: (TextContent | ImageContent)[] = [];
  const textFiles = includeTextAttachments
    ? attachmentList.filter((attachment) => attachment.kind === "text" && attachment.text)
    : [];
  const textPrefix = textFiles
    .map((attachment) => `Attached file: ${attachment.name}\n\`\`\`\n${attachment.text}\n\`\`\``)
    .join("\n\n");
  const readableDocuments = nonGrabAttachments.filter(
    (attachment) => attachment.kind === "document" && Boolean(attachment.data),
  );
  for (const doc of readableDocuments) {
    if (doc.data) rememberPdfFilename(doc.data, doc.name);
  }
  const extractedDocuments = supportsPdf
    ? ""
    : readableDocuments
        .map((attachment) => extractPdfTextFromBase64ForPrompt(attachment.data!, attachment.name))
        .join("\n\n");
  const readableImagesById = new Map(
    attachmentList
      .filter((attachment) => attachment.kind === "image" && Boolean(attachment.data))
      .map((attachment) => [attachment.id, attachment] as const),
  );
  const grabbedForPrompt = hasGrabbedText
    ? grabbedElements!.map((element) => {
        if (
          supportsImages &&
          element.thumbnailAttachmentId &&
          readableImagesById.has(element.thumbnailAttachmentId)
        ) {
          return element;
        }
        if (element.thumbnailAttachmentId === undefined) return element;
        const { thumbnailAttachmentId: _omitted, ...withoutThumb } = element;
        return withoutThumb;
      })
    : undefined;
  const grabbedText = hasGrabbedText
    ? formatGrabbedElementsForPrompt(grabbedForPrompt, {
        includeThumbnailNote: supportsImages,
      })
    : "";
  const imageReferences = supportsImages
    ? ""
    : nonGrabAttachments
        .filter((attachment) => attachment.kind === "image" && attachment.data)
        .map(
          (attachment) =>
            `Attached image reference: ${visionAttachmentAlias(attachment)} (${attachment.name}).`,
        )
        .join("\n");
  // An image or document whose stored file is gone is named, so the model knows
  // the person shared one even though it can no longer be shown.
  const unavailableImages = nonGrabAttachments
    .filter((attachment) => attachment.kind === "image" && !attachment.data)
    .map((attachment) => `[Image unavailable: ${attachment.name}]`)
    .join("\n");
  const unavailableDocuments = nonGrabAttachments
    .filter((attachment) => attachment.kind === "document" && !attachment.data)
    .map((attachment) => `[Document unavailable: ${attachment.name}]`)
    .join("\n");
  const combinedText = (
    contentFirst
      ? [
          content,
          textPrefix,
          extractedDocuments,
          grabbedText,
          imageReferences,
          unavailableImages,
          unavailableDocuments,
        ]
      : [
          textPrefix,
          extractedDocuments,
          grabbedText,
          content,
          imageReferences,
          unavailableImages,
          unavailableDocuments,
        ]
  )
    .filter(Boolean)
    .join("\n\n");
  if (combinedText) parts.push({ type: "text", text: combinedText });
  if (supportsImages) {
    for (const attachment of nonGrabAttachments) {
      if (attachment.kind === "image" && attachment.data) {
        parts.push({
          type: "image",
          data: attachment.data,
          mimeType: attachment.mimeType,
        });
      }
    }
    const emittedThumbnails = new Set<string>();
    for (const element of grabbedElements ?? []) {
      const thumbId = element.thumbnailAttachmentId;
      if (!thumbId || emittedThumbnails.has(thumbId)) continue;
      const thumb = readableImagesById.get(thumbId);
      if (thumb?.data) {
        emittedThumbnails.add(thumbId);
        parts.push({
          type: "image",
          data: thumb.data,
          mimeType: thumb.mimeType,
        });
      }
    }
  }
  if (supportsPdf) {
    for (const attachment of readableDocuments) {
      if (attachment.data) {
        parts.push({
          type: "image",
          data: attachment.data,
          mimeType: attachment.mimeType,
        });
      }
    }
  }
  return { role: "user", content: parts.length ? parts : content, timestamp };
}

/** Build the ordinary bounded text payload before Pi wraps an explicit skill invocation. */
export function chatUserTextWithAttachments(
  content: string,
  attachments: ChatStartParams["messages"][number]["attachments"],
  maxBytes = Number.MAX_SAFE_INTEGER,
  grabbedElements?: readonly GrabbedElementContextV1[],
): string {
  const textFiles: string[] = [];
  let totalBytes = Buffer.byteLength(content, "utf8");
  for (const attachment of attachments ?? []) {
    if (attachment.kind === "text" && typeof attachment.text === "string") {
      const textFile = `Attached file: ${attachment.name}\n\`\`\`\n${attachment.text}\n\`\`\``;
      totalBytes += Buffer.byteLength(textFile, "utf8");
      if (textFiles.length > 0 || content) totalBytes += 2;
      if (totalBytes > maxBytes) {
        throw new SkillInvocationError(
          "instructions_too_large",
          "The selected skill and message exceed Aiden’s invocation limit.",
        );
      }
      textFiles.push(textFile);
    }
  }
  const grabbedText = formatGrabbedElementsForPrompt(grabbedElements, {
    includeThumbnailNote: false,
  });
  if (grabbedText) {
    totalBytes += Buffer.byteLength(grabbedText, "utf8");
    if (textFiles.length > 0 || content) totalBytes += 2;
  }
  if (totalBytes > maxBytes) {
    throw new SkillInvocationError(
      "instructions_too_large",
      "The selected skill and message exceed Aiden’s invocation limit.",
    );
  }
  const textPrefix = textFiles.join("\n\n");
  return [textPrefix, grabbedText, content].filter(Boolean).join("\n\n");
}

export interface DraftAttachmentDescriptor {
  id: string;
  name: string;
  kind: "image" | "text" | "document";
  mimeType: string;
  textLength?: number;
}

/**
 * Rebuild draft attachment descriptors into the shape `draftUserPiMessage`
 * consumes. Images and native PDFs are priced flat; text attachments and
 * non-PDF-model document fallbacks are priced by bounded character count.
 */
export function draftAttachmentsForProjection(
  attachments: readonly DraftAttachmentDescriptor[] | undefined,
  supportsPdf = false,
): {
  attachments: Parameters<typeof draftUserPiMessage>[1];
  extraTextChars: number;
} {
  let extraTextChars = 0;
  const normalized = attachments?.map((attachment) => {
    const textLength = attachment.textLength ?? 0;
    if (attachment.kind === "document" && !supportsPdf) {
      const fallbackChars =
        attachment.textLength !== undefined
          ? Math.min(attachment.textLength, DEFAULT_MAX_PDF_TEXT_CHARS)
          : DEFAULT_MAX_PDF_TEXT_CHARS;
      if (fallbackChars > 1) {
        extraTextChars += fallbackChars - 1;
      }
      return {
        id: attachment.id,
        name: attachment.name,
        mimeType: attachment.mimeType,
        kind: "text" as const,
        size: fallbackChars,
        text: fallbackChars > 0 ? "x" : "",
      };
    }
    const isBinary = attachment.kind === "image" || attachment.kind === "document";
    if (!isBinary && textLength > 1) {
      extraTextChars += textLength - 1;
    }
    return {
      id: attachment.id,
      name: attachment.name,
      mimeType: attachment.mimeType,
      kind: attachment.kind,
      size: textLength,
      ...(isBinary ? { data: "x" } : { text: textLength > 0 ? "x" : "" }),
    };
  });
  return { attachments: normalized, extraTextChars };
}

/** Shape a not-yet-sent draft exactly as the next request will carry it. */
export function draftUserPiMessage(
  content: string,
  attachments: ChatStartParams["messages"][number]["attachments"],
  supportsImages: boolean,
  grabbedElements?: readonly GrabbedElementContextV1[],
  supportsPdf = false,
): Message {
  return userMessage(
    content,
    attachments,
    supportsImages,
    Date.now(),
    false,
    true,
    grabbedElements,
    true,
    supportsPdf,
  );
}

function assistantTextMessage(content: string, model: Model<Api>, timestamp: number): Message {
  return {
    role: "assistant",
    content: [{ type: "text", text: content }],
    api: model.api,
    provider: model.provider,
    model: model.id,
    usage: ZERO_USAGE,
    stopReason: "stop",
    timestamp,
  };
}

/** Rehydrate Aiden chat history using the generation's exact Pi image & PDF gates. */
export function toPiMessages(
  params: ChatStartParams,
  model: Model<Api>,
  supportsImages: boolean,
  supportsPdf = false,
): Message[] {
  const now = Date.now();
  return params.messages.map((message): Message => {
    if (message.role === "assistant") {
      return assistantTextMessage(message.content, model, now);
    }

    return userMessage(
      message.content,
      message.attachments,
      supportsImages,
      now,
      false,
      true,
      message.grabbedElements,
      true,
      supportsPdf,
    );
  });
}

/**
 * Rehydrate one main-process-owned chat message for Pi's private session
 * journal. Unlike the renderer start payload, this keeps the persisted
 * timestamp and stable chat-message identity is recorded separately by the
 * journal synchronizer.
 */
export function chatMessageToPiMessage(
  message: ChatMessage,
  model: Model<Api>,
  supportsImages: boolean,
  currentTurnContent?: string,
  supportsPdf = false,
): Message {
  if (message.role === "user" && currentTurnContent !== undefined) {
    return userMessage(
      currentTurnContent,
      message.attachments,
      supportsImages,
      message.createdAt,
      true,
      false,
      message.grabbedElements,
      false,
      supportsPdf,
    );
  }
  if (message.role === "assistant") {
    if (message.pi) return structuredClone(message.pi);
    const displayedImageCount = !message.content.trim()
      ? withoutVisualSnapshots(message.attachments ?? []).filter(
          (attachment) => attachment.kind === "image",
        ).length
      : 0;
    const content =
      displayedImageCount > 0
        ? `[Assistant displayed ${displayedImageCount} inline image${displayedImageCount === 1 ? "" : "s"}.]`
        : message.content;
    return assistantTextMessage(content, model, message.createdAt);
  }
  return userMessage(
    message.content,
    message.attachments,
    supportsImages,
    message.createdAt,
    false,
    true,
    message.role === "user" ? message.grabbedElements : undefined,
    true,
    supportsPdf,
  );
}
