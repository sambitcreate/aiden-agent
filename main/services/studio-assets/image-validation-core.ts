import { displayImageDimensions, validateDisplayImageDimensions } from "../display-image-extension.js";
import {
  STUDIO_ASSET_LIMITS,
  StudioAssetError,
  type StudioAssetLimits,
  type StudioAssetMediaType,
} from "./contract.js";

const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

function ascii(bytes: Uint8Array, start: number, end: number): string {
  return String.fromCharCode(...bytes.subarray(start, end));
}

function isAllZero(bytes: Uint8Array, from: number): boolean {
  for (let index = from; index < bytes.length; index += 1) {
    if (bytes[index] !== 0) return false;
  }
  return true;
}

/**
 * Finds the end of a valid static PNG (immediately after IEND) when only benign null
 * padding trails it. Returns undefined if the PNG structure is invalid or non-null bytes
 * follow IEND (so the caller falls through to the strict validator and rejects it).
 */
function pngCanonicalEnd(bytes: Buffer): number | undefined {
  let offset = 8;
  let sawHeader = false;
  let sawData = false;
  while (offset + 12 <= bytes.length) {
    const length = bytes.readUInt32BE(offset);
    const end = offset + 12 + length;
    if (end > bytes.length) return undefined;
    const type = bytes.toString("ascii", offset + 4, offset + 8);
    if (type === "acTL" || type === "fcTL" || type === "fdAT") return undefined;
    if (!sawHeader) {
      if (type !== "IHDR" || length !== 13) return undefined;
      sawHeader = true;
    } else if (type === "IHDR") {
      return undefined;
    }
    if (type === "IDAT") sawData = true;
    if (type === "IEND") {
      if (length !== 0 || !sawData) return undefined;
      return isAllZero(bytes, end) ? end : undefined;
    }
    offset = end;
  }
  return undefined;
}

function isSofMarker(marker: number): boolean {
  return (
    (marker >= 0xc0 && marker <= 0xc3) ||
    (marker >= 0xc5 && marker <= 0xc7) ||
    (marker >= 0xc9 && marker <= 0xcb) ||
    (marker >= 0xcd && marker <= 0xcf)
  );
}

/**
 * Checks whether trailing bytes after a primary JPEG EOI (0xff 0xd9) are benign:
 * null padding, an MPF secondary JPEG (0xff 0xd8 0xff), or a Motion Photo / ISO-BMFF
 * container (ftyp box, MotionPhoto, or Samsung SEFT trailer).
 */
function hasBenignJpegTrailer(bytes: Buffer, eoiEnd: number): boolean {
  if (eoiEnd >= bytes.length) return true;
  if (isAllZero(bytes, eoiEnd)) return true;
  let start = eoiEnd;
  while (start < bytes.length && bytes[start] === 0x00) start += 1;
  const remaining = bytes.length - start;
  // MPF / embedded secondary JPEG
  if (remaining >= 3 && bytes[start] === 0xff && bytes[start + 1] === 0xd8 && bytes[start + 2] === 0xff) {
    return true;
  }
  // ISO-BMFF Motion Photo MP4 trailer: 4-byte size + "ftyp"
  if (remaining >= 12 && bytes.toString("ascii", start + 4, start + 8) === "ftyp") {
    const boxSize = bytes.readUInt32BE(start);
    if (boxSize >= 8 && start + boxSize <= bytes.length) return true;
  }
  // Samsung SEFT / Google MotionPhoto trailers often prefix the MP4 box with a short marker.
  const probeEnd = Math.min(bytes.length, start + 256);
  const probe = bytes.subarray(start, probeEnd);
  if (probe.includes("ftyp") || probe.includes("SEFT") || probe.includes("MotionPhoto")) {
    return true;
  }
  return false;
}

/**
 * Walks JPEG segments from SOI through any entropy-coded scans to find the primary EOI
 * marker (`0xff 0xd9`). Returns the byte offset right after EOI when the primary stream
 * is structurally sound and any trailing bytes are benign padding or MPF/Motion-Photo data.
 */
function jpegCanonicalEnd(bytes: Buffer): number | undefined {
  if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) return undefined;
  let offset = 2;
  let sawSof = false;
  while (offset < bytes.length) {
    if (bytes[offset] !== 0xff) return undefined;
    while (offset < bytes.length && bytes[offset] === 0xff) offset += 1;
    if (offset >= bytes.length) return undefined;
    const marker = bytes[offset++]!;
    if (marker === 0xd9) {
      if (!sawSof) return undefined;
      return hasBenignJpegTrailer(bytes, offset) ? offset : undefined;
    }
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) continue;
    if (offset + 2 > bytes.length) return undefined;
    const length = bytes.readUInt16BE(offset);
    if (length < 2 || offset + length > bytes.length) return undefined;
    if (isSofMarker(marker)) sawSof = true;
    offset += length;
    if (marker === 0xda) {
      // Entropy-coded scan data: 0xff 0x00 is a stuffed literal byte, 0xff 0xd0..0xd7 are restart markers.
      while (offset < bytes.length) {
        if (bytes[offset] !== 0xff) {
          offset += 1;
          continue;
        }
        let next = offset + 1;
        while (next < bytes.length && bytes[next] === 0xff) next += 1;
        if (next >= bytes.length) return undefined;
        const scanMarker = bytes[next]!;
        if (scanMarker === 0x00 || (scanMarker >= 0xd0 && scanMarker <= 0xd7)) {
          offset = next + 1;
          continue;
        }
        // Rewind to the 0xff marker start so the outer loop handles it (e.g. EOI 0xd9 or another SOS).
        offset = next - 1;
        break;
      }
    }
  }
  return undefined;
}

function canonicalImageSlice(buffer: Buffer, mediaType: StudioAssetMediaType): Buffer {
  if (mediaType === "image/png") {
    const end = pngCanonicalEnd(buffer);
    return end !== undefined && end < buffer.length ? buffer.subarray(0, end) : buffer;
  }
  if (mediaType === "image/jpeg") {
    const end = jpegCanonicalEnd(buffer);
    return end !== undefined && end < buffer.length ? buffer.subarray(0, end) : buffer;
  }
  return buffer;
}

/** Content decides the type; extensions and declared MIME types never do. */
export function sniffStudioImageType(bytes: Uint8Array): StudioAssetMediaType | undefined {
  if (bytes.length >= 8 && PNG_SIGNATURE.every((byte, index) => bytes[index] === byte)) return "image/png";
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return "image/jpeg";
  if (bytes.length >= 12 && ascii(bytes, 0, 4) === "RIFF" && ascii(bytes, 8, 12) === "WEBP") return "image/webp";
  return undefined;
}

export function validateStudioImage(
  bytes: Uint8Array,
  declaredMimeType: string | undefined,
  // Custom limits can only tighten the global display limits, never loosen them.
  limits: Pick<StudioAssetLimits, "maxEdge" | "maxPixels"> = STUDIO_ASSET_LIMITS,
): { mediaType: StudioAssetMediaType; width: number; height: number } {
  const mediaType = sniffStudioImageType(bytes);
  if (!mediaType) {
    throw new StudioAssetError("invalid_image", "Only PNG, JPEG and WebP images are supported.");
  }
  const declared = declaredMimeType?.split(";", 1)[0]?.trim().toLowerCase();
  if (declared !== undefined && declared !== mediaType && !(declared === "image/jpg" && mediaType === "image/jpeg")) {
    throw new StudioAssetError("invalid_image", "The declared image type does not match its contents.");
  }
  const buffer = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const dimensions = displayImageDimensions(buffer, mediaType);
  if (!dimensions || dimensions.width < 1 || dimensions.height < 1) {
    throw new StudioAssetError("invalid_image", "The image is malformed.");
  }
  if (
    dimensions.width > limits.maxEdge ||
    dimensions.height > limits.maxEdge ||
    dimensions.width * dimensions.height > limits.maxPixels
  ) {
    throw new StudioAssetError("too_large", "The image is too large to decode safely.");
  }
  const validationBuffer = canonicalImageSlice(buffer, mediaType);
  try {
    validateDisplayImageDimensions(validationBuffer, mediaType, "The image");
  } catch (error) {
    throw new StudioAssetError(
      "invalid_image",
      error instanceof Error ? error.message : "The image is malformed.",
    );
  }
  return { mediaType, width: dimensions.width, height: dimensions.height };
}
