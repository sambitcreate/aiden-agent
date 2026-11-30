import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { STUDIO_ASSET_LIMITS } from "./contract.js";
import { sniffStudioImageType } from "./image-validation-core.js";
import type { StudioAssetThumbnailer } from "./store.js";

const execFileAsync = promisify(execFile);
export const WEBP_DECODE_TIMEOUT_MS = 15_000;
const SIPS_BINARY = "/usr/bin/sips";
const DRAG_ICON_EDGE = 64;

/** A 1×1 transparent PNG: startDrag needs a non-empty icon even when the image itself can't be decoded. */
export const FALLBACK_DRAG_ICON =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

export interface NativeImageLike {
  isEmpty(): boolean;
  getSize(scaleFactor?: number): { width: number; height: number };
  resize(options: { width?: number; height?: number; quality?: "good" | "better" | "best" }): NativeImageLike;
  toPNG(options?: { scaleFactor?: number }): Buffer;
}

export interface ImageDecodeDependencies {
  createFromBuffer?: (buffer: Buffer, options?: { scaleFactor?: number }) => NativeImageLike;
  /** Cross-platform WebP-to-PNG decoder seam (production passes offscreen Chromium fallback; tests inject a fake). */
  decodeWebpToPng?: (bytes: Uint8Array, maxEdge?: number) => Promise<Uint8Array | null>;
}

/**
 * macOS fallback using the system `/usr/bin/sips` binary with an isolated temporary directory
 * and fixed filenames (never shell-interpolating untrusted paths).
 */
export async function decodeWebpWithSips(bytes: Uint8Array, maxEdge?: number): Promise<Uint8Array | null> {
  if (process.platform !== "darwin") return null;
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-webp-"));
  try {
    const inputPath = path.join(dir, "input.webp");
    const outputPath = path.join(dir, "output.png");
    await fs.writeFile(inputPath, bytes, { mode: 0o600 });
    const args = ["-s", "format", "png"];
    if (typeof maxEdge === "number" && Number.isFinite(maxEdge) && maxEdge > 0) {
      args.push("-Z", String(Math.trunc(maxEdge)));
    }
    args.push(inputPath, "--out", outputPath);
    await execFileAsync(SIPS_BINARY, args, { timeout: WEBP_DECODE_TIMEOUT_MS, maxBuffer: 1024 * 1024 });
    const png = await fs.readFile(outputPath);
    return png.byteLength > 0 ? new Uint8Array(png) : null;
  } catch {
    return null;
  } finally {
    await fs.rm(dir, { recursive: true, force: true }).catch(() => undefined);
  }
}

function pngDimensions(bytes: Uint8Array): { width: number; height: number } | undefined {
  if (bytes.byteLength < 24) return undefined;
  const buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (buf.toString("ascii", 12, 16) !== "IHDR") return undefined;
  const width = buf.readUInt32BE(16);
  const height = buf.readUInt32BE(20);
  return width > 0 && height > 0 ? { width, height } : undefined;
}

/**
 * Decodes PNG, JPEG, or WebP bytes into PNG bytes (optionally resized to `maxEdge` on the
 * longest side). Returns null when the bytes cannot be decoded.
 */
export async function decodeStudioImageToPng(
  bytes: Uint8Array,
  options: { maxEdge?: number; deps?: ImageDecodeDependencies } = {},
): Promise<{ bytes: Uint8Array; width: number; height: number } | null> {
  const createFromBuffer = options.deps?.createFromBuffer;
  const buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (typeof createFromBuffer === "function") {
    const decoded = createFromBuffer(buf, { scaleFactor: 1 });
    if (!decoded.isEmpty()) {
      const size = decoded.getSize(1);
      if (options.maxEdge !== undefined && Math.max(size.width, size.height) > options.maxEdge) {
        const scale = Math.min(1, options.maxEdge / Math.max(size.width, size.height));
        const width = Math.max(1, Math.round(size.width * scale));
        const height = Math.max(1, Math.round(size.height * scale));
        const resized = decoded.resize({ width, height, quality: "good" });
        if (resized.isEmpty()) return null;
        return { bytes: new Uint8Array(resized.toPNG({ scaleFactor: 1 })), width, height };
      }
      return { bytes: new Uint8Array(decoded.toPNG({ scaleFactor: 1 })), width: size.width, height: size.height };
    }
  }
  if (sniffStudioImageType(bytes) !== "image/webp") return null;
  const decodeWebp = options.deps?.decodeWebpToPng ?? decodeWebpWithSips;
  const png = await decodeWebp(bytes, options.maxEdge);
  if (!png || png.byteLength === 0) return null;
  if (typeof createFromBuffer === "function") {
    const decoded = createFromBuffer(Buffer.from(png.buffer, png.byteOffset, png.byteLength), { scaleFactor: 1 });
    if (!decoded.isEmpty()) {
      const size = decoded.getSize(1);
      if (options.maxEdge !== undefined && Math.max(size.width, size.height) > options.maxEdge) {
        const scale = Math.min(1, options.maxEdge / Math.max(size.width, size.height));
        const width = Math.max(1, Math.round(size.width * scale));
        const height = Math.max(1, Math.round(size.height * scale));
        const resized = decoded.resize({ width, height, quality: "good" });
        if (!resized.isEmpty()) {
          return { bytes: new Uint8Array(resized.toPNG({ scaleFactor: 1 })), width, height };
        }
      }
      return { bytes: png, width: size.width, height: size.height };
    }
  }
  const dims = pngDimensions(png);
  if (!dims) return null;
  return { bytes: png, width: dims.width, height: dims.height };
}

export function createStudioThumbnailer(deps: ImageDecodeDependencies): StudioAssetThumbnailer {
  return {
    async render({ bytes, edge }) {
      const result = await decodeStudioImageToPng(bytes, { maxEdge: edge, deps });
      if (!result) throw new Error("The image could not be decoded.");
      return result;
    },
  };
}

/** Decodes PNG, JPEG, or WebP bytes and writes the decoded image to the clipboard. */
export async function copyStudioImageBytes<TImage extends NativeImageLike>(
  bytes: Uint8Array,
  deps: {
    createFromBuffer: (buffer: Buffer, options?: { scaleFactor?: number }) => TImage;
    writeImage: (image: TImage) => void;
    decode?: ImageDecodeDependencies;
  },
): Promise<boolean> {
  const direct = deps.createFromBuffer(Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength));
  if (!direct.isEmpty()) {
    deps.writeImage(direct);
    return true;
  }
  const png = await decodeStudioImageToPng(bytes, {
    deps: { createFromBuffer: deps.createFromBuffer, ...deps.decode },
  });
  if (!png) return false;
  const decoded = deps.createFromBuffer(Buffer.from(png.bytes.buffer, png.bytes.byteOffset, png.bytes.byteLength));
  if (decoded.isEmpty()) return false;
  deps.writeImage(decoded);
  return true;
}

/** Builds a resized drag icon from a PNG, JPEG, or WebP file, falling back to a 1x1 icon only if decode fails. */
export async function dragIconForStudioFile<TImage extends NativeImageLike>(
  file: string,
  deps: {
    createFromPath: (filePath: string) => TImage;
    createFromBuffer: (buffer: Buffer, options?: { scaleFactor?: number }) => TImage;
    createFromDataURL: (url: string) => TImage;
    decode?: ImageDecodeDependencies;
  },
): Promise<TImage> {
  const direct = deps.createFromPath(file);
  if (!direct.isEmpty()) {
    const size = direct.getSize();
    return direct.resize(size.width >= size.height ? { width: DRAG_ICON_EDGE } : { height: DRAG_ICON_EDGE }) as TImage;
  }
  try {
    const stat = await fs.stat(file);
    if (stat.isFile() && stat.size > 0 && stat.size <= STUDIO_ASSET_LIMITS.maxAssetBytes) {
      const bytes = await fs.readFile(file);
      const png = await decodeStudioImageToPng(bytes, {
        maxEdge: DRAG_ICON_EDGE,
        deps: { createFromBuffer: deps.createFromBuffer, ...deps.decode },
      });
      if (png) {
        const icon = deps.createFromBuffer(Buffer.from(png.bytes.buffer, png.bytes.byteOffset, png.bytes.byteLength));
        if (!icon.isEmpty()) return icon;
      }
    }
  } catch {
    // Fall back to the 1x1 transparent icon below.
  }
  return deps.createFromDataURL(FALLBACK_DRAG_ICON);
}
