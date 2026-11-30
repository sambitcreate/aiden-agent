import type { ImageContent } from "@earendil-works/pi-ai";
import { isRecord } from "../shared/guards.js";
import { hasCanonicalBase64Padding, validateDisplayImageDimensions } from "./display-image-extension.js";

export const MAX_GENERATED_IMAGES = 4;
/** Maximum decoded size of any single generated or reference image. */
export const MAX_GENERATED_IMAGE_BYTES = 8 * 1024 * 1024;
/** Maximum combined decoded size across a 4-image generation batch. */
export const MAX_GENERATED_TOTAL_BYTES = 32 * 1024 * 1024;
const OUTPUT_MIME_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const BASE64 = /^[A-Za-z0-9+/]+={0,2}$/u;

export interface ParsedGeneratedImages {
  images: ImageContent[];
  sizes: { bytes: number; pixels: number; width: number; height: number }[];
  description: string;
  truncated: boolean;
}

export interface ParseGeneratedImagesOptions {
  name?: string;
  overflow?: "reject" | "truncate";
  /** Maximum number of images accepted in this batch. Default MAX_GENERATED_IMAGES (4). */
  maxImages?: number;
  /** Maximum combined decoded bytes across the batch. Default MAX_GENERATED_TOTAL_BYTES (32 MiB). */
  maxTotalBytes?: number;
}

/**
 * Validates provider image output, or reference images, with one decode per image.
 * Every individual image is bounded to 8 MiB, while a multi-image batch allows
 * up to 32 MiB combined by default so 4 high-res PNGs are not truncated early.
 * "reject" fails past the count or byte limit; "truncate" (Create Images) keeps
 * the first valid images that fit and flags the rest, so a paid attempt is never
 * failed for returning extra interim images.
 */
export function parseGeneratedImages(
  output: unknown,
  options: ParseGeneratedImagesOptions = {},
): ParsedGeneratedImages {
  const name = options.name ?? "Generated image";
  const truncate = options.overflow === "truncate";
  const maxImages = options.maxImages ?? MAX_GENERATED_IMAGES;
  const maxTotalBytes = options.maxTotalBytes ?? MAX_GENERATED_TOTAL_BYTES;
  if (!Array.isArray(output) || output.length > 64) throw new Error("Invalid image-generation output.");
  const images: ImageContent[] = [];
  const sizes: ParsedGeneratedImages["sizes"] = [];
  let bytes = 0;
  let description = "";
  let truncated = false;
  for (const raw of output) {
    if (!isRecord(raw)) {
      if (truncate) continue;
      throw new Error("Invalid image-generation content.");
    }
    if (raw.type === "text") {
      if (typeof raw.text !== "string" || Buffer.byteLength(raw.text, "utf8") > 32_768) {
        // A paid result is not failed for an unusable caption.
        if (truncate) continue;
        throw new Error("Invalid image description.");
      }
      description += raw.text.slice(0, Math.max(0, 8192 - description.length));
      continue;
    }
    try {
      if (
        raw.type !== "image" ||
        typeof raw.data !== "string" ||
        typeof raw.mimeType !== "string" ||
        !OUTPUT_MIME_TYPES.includes(raw.mimeType) ||
        raw.data.length > Math.ceil(MAX_GENERATED_IMAGE_BYTES / 3) * 4 ||
        raw.data.length % 4 !== 0 ||
        !BASE64.test(raw.data)
      ) {
        throw new Error("Invalid generated image data.");
      }
      if (!hasCanonicalBase64Padding(raw.data)) throw new Error("Invalid generated image encoding.");
      const data = Buffer.from(raw.data, "base64");
      if (data.length > MAX_GENERATED_IMAGE_BYTES) {
        throw new Error("Invalid generated image data.");
      }
      if (bytes + data.length > maxTotalBytes || images.length >= maxImages) {
        if (truncate) {
          truncated = true;
          continue;
        }
        const totalMiB = Math.round(maxTotalBytes / (1024 * 1024));
        throw new Error(`Generated images exceed the ${maxImages}-image or ${totalMiB} MiB output limit.`);
      }
      const size = validateDisplayImageDimensions(data, raw.mimeType, name);
      bytes += data.length;
      images.push({ type: "image", data: raw.data, mimeType: raw.mimeType });
      sizes.push({ bytes: data.length, pixels: size.width * size.height, width: size.width, height: size.height });
    } catch (error) {
      if (!truncate) throw error;
      // Truncate mode skips a malformed interim image instead of failing the paid result.
      truncated = true;
    }
  }
  if (images.length === 0) throw new Error("The model returned no generated images.");
  return { images, sizes, description, truncated };
}
