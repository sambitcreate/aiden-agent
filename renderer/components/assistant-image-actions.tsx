import * as React from "react";
import { useRouter } from "@tanstack/react-router";
import { createImagesIpc } from "../lib/create-images-ipc";
import type { Attachment } from "../lib/types";
import {
  IMAGE_WORKFLOW_LIMITS,
  type ImageInputNode,
  type WorkflowDocV1,
} from "../shared/images/schema";
import { toast } from "./ui";

export const OPEN_IMAGE_WORKFLOW_EVENT = "aiden:open-image-workflow";

export interface OpenChatImageInImagesDeps {
  createImages?: Pick<typeof createImagesIpc, "importImage" | "create" | "save">;
  fetchImpl?: typeof fetch;
  nextNodeId?: () => string;
  navigate: (workflowId: string) => Promise<unknown> | void;
}

export function base64ToUint8Array(base64: string): Uint8Array {
  const binary = globalThis.atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

export function workflowTitleFromAttachmentName(name: string | undefined): string {
  const trimmed = (name ?? "").trim();
  if (!trimmed) return "Chat image";
  const withoutExtension = trimmed.replace(/\.[a-z0-9]{1,8}$/iu, "").trim();
  const base = withoutExtension || trimmed;
  return base.slice(0, IMAGE_WORKFLOW_LIMITS.maxTitleLength);
}

async function readAttachmentImageBytes(
  attachment: Attachment,
  source: string,
  fetchImpl: typeof fetch,
): Promise<Uint8Array> {
  if (attachment.data) {
    return base64ToUint8Array(attachment.data);
  }
  const response = await fetchImpl(source);
  if (!response.ok) {
    throw new Error("Aiden couldn't read the image bytes.");
  }
  return new Uint8Array(await response.arrayBuffer());
}

function defaultNodeId(): string {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return globalThis.crypto.randomUUID();
  }
  return `img-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

/**
 * Imports a settled chat image into Create Images, builds a blank workflow
 * seeded with an Image Input node (never auto-running), and opens it.
 */
export async function openChatImageInImages(
  input: { attachment: Attachment; source: string },
  deps: OpenChatImageInImagesDeps,
): Promise<string | null> {
  const createImages = deps.createImages ?? createImagesIpc;
  const fetchImpl = deps.fetchImpl ?? globalThis.fetch;
  const nextNodeId = deps.nextNodeId ?? defaultNodeId;

  const bytes = await readAttachmentImageBytes(input.attachment, input.source, fetchImpl);
  if (bytes.byteLength === 0) {
    throw new Error("The image is empty and couldn't be imported.");
  }

  const imported = await createImages.importImage({
    source: "bytes",
    name: input.attachment.name || "Chat image",
    mimeType: input.attachment.mimeType,
    data: bytes,
  });
  if ("cancelled" in imported) return null;

  const title = workflowTitleFromAttachmentName(input.attachment.name);
  const { workflow } = await createImages.create({ template: "blank", title });

  const imageInputNode: ImageInputNode = {
    id: nextNodeId().toLowerCase(),
    type: "image-input",
    position: { x: 160, y: 160 },
    data: {
      assetId: imported.assetId,
      ...(input.attachment.name
        ? { label: input.attachment.name.slice(0, IMAGE_WORKFLOW_LIMITS.maxLabelLength) }
        : {}),
    },
  };

  const document: WorkflowDocV1 = {
    ...workflow,
    nodes: [...workflow.nodes, imageInputNode],
  };

  const saved = await createImages.save({
    workflowId: workflow.id,
    baseRevision: workflow.revision,
    document,
  });
  if (!saved.ok) {
    throw new Error("Aiden couldn't save the new image workflow.");
  }

  await deps.navigate(workflow.id);
  return workflow.id;
}

type OptionalRouter = {
  navigate?: (options: { to: "/images/$workflowId"; params: { workflowId: string } }) => Promise<unknown>;
};

export function useOpenChatImageInImages(attachment: Attachment, source: string) {
  const router = useRouter({ warn: false }) as unknown as OptionalRouter | undefined;
  const pendingRef = React.useRef(false);

  return React.useCallback(async () => {
    if (pendingRef.current) return;
    pendingRef.current = true;
    try {
      await openChatImageInImages(
        { attachment, source },
        {
          navigate: async (workflowId) => {
            if (router?.navigate) {
              await router.navigate({ to: "/images/$workflowId", params: { workflowId } });
              return;
            }
            if (typeof window !== "undefined") {
              window.dispatchEvent(
                new CustomEvent(OPEN_IMAGE_WORKFLOW_EVENT, { detail: { workflowId } }),
              );
            }
          },
        },
      );
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : "Aiden couldn't open the image in Create Images.",
      );
    } finally {
      pendingRef.current = false;
    }
  }, [attachment, router, source]);
}
