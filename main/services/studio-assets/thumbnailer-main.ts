import { app, BrowserWindow, nativeImage } from "../../platform.js";
import type { StudioAssetThumbnailer } from "./store.js";
import {
  createStudioThumbnailer,
  decodeStudioImageToPng as decodeStudioImageToPngCore,
  decodeWebpWithSips,
  WEBP_DECODE_TIMEOUT_MS,
  type ImageDecodeDependencies,
} from "./thumbnailer-core.js";

export type { ImageDecodeDependencies } from "./thumbnailer-core.js";

/**
 * Decodes a WebP image via a hidden, sandboxed Electron BrowserWindow canvas. Works on all
 * platforms (macOS, Linux, Windows) because Chromium decodes WebP natively.
 */
async function decodeWebpInOffscreenWindow(bytes: Uint8Array, maxEdge?: number): Promise<Uint8Array | null> {
  if (!BrowserWindow || typeof BrowserWindow !== "function") return null;
  if (app && typeof app.isReady === "function" && !app.isReady()) return null;
  let win: Electron.BrowserWindow | null = null;
  try {
    win = new BrowserWindow({
      show: false,
      width: 1,
      height: 1,
      webPreferences: {
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        offscreen: true,
      },
    });
    await win.loadURL("about:blank");
    const base64 = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
    const edgeLimit = typeof maxEdge === "number" && Number.isFinite(maxEdge) && maxEdge > 0 ? Math.trunc(maxEdge) : 0;
    const script = `(async () => {
      const b64 = ${JSON.stringify(base64)};
      const edge = ${edgeLimit};
      const binary = atob(b64);
      const arr = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i += 1) arr[i] = binary.charCodeAt(i);
      const blob = new Blob([arr], { type: "image/webp" });
      const bitmap = await createImageBitmap(blob);
      try {
        const scale = edge > 0 ? Math.min(1, edge / Math.max(bitmap.width, bitmap.height)) : 1;
        const width = Math.max(1, Math.round(bitmap.width * scale));
        const height = Math.max(1, Math.round(bitmap.height * scale));
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        const ctx = canvas.getContext("2d");
        if (!ctx) return null;
        ctx.drawImage(bitmap, 0, 0, width, height);
        const dataUrl = canvas.toDataURL("image/png");
        const prefix = "data:image/png;base64,";
        return dataUrl.startsWith(prefix) ? dataUrl.slice(prefix.length) : null;
      } finally {
        bitmap.close();
      }
    })()`;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const pngBase64 = await Promise.race([
      win.webContents.executeJavaScript(script, true) as Promise<string | null>,
      new Promise<null>((resolve) => {
        timer = setTimeout(() => resolve(null), WEBP_DECODE_TIMEOUT_MS);
        timer.unref?.();
      }),
    ]).finally(() => {
      if (timer !== undefined) clearTimeout(timer);
    });
    if (typeof pngBase64 !== "string" || pngBase64.length === 0) return null;
    return new Uint8Array(Buffer.from(pngBase64, "base64"));
  } catch {
    return null;
  } finally {
    if (win && !win.isDestroyed()) win.destroy();
  }
}

export async function defaultDecodeWebpToPng(bytes: Uint8Array, maxEdge?: number): Promise<Uint8Array | null> {
  if (process.platform === "darwin") {
    const viaSips = await decodeWebpWithSips(bytes, maxEdge);
    if (viaSips) return viaSips;
  }
  return decodeWebpInOffscreenWindow(bytes, maxEdge);
}

export function mainImageDecodeDeps(overrides?: ImageDecodeDependencies): ImageDecodeDependencies {
  return {
    createFromBuffer:
      overrides?.createFromBuffer ??
      (nativeImage && typeof nativeImage.createFromBuffer === "function"
        ? (buf, opts) => nativeImage.createFromBuffer(buf, opts)
        : undefined),
    decodeWebpToPng: overrides?.decodeWebpToPng ?? defaultDecodeWebpToPng,
  };
}

export function decodeStudioImageToPng(
  bytes: Uint8Array,
  options: { maxEdge?: number; deps?: ImageDecodeDependencies } = {},
) {
  return decodeStudioImageToPngCore(bytes, {
    ...(options.maxEdge !== undefined ? { maxEdge: options.maxEdge } : {}),
    deps: mainImageDecodeDeps(options.deps),
  });
}

/** Chromium/sips decode, longest-edge resize, PNG re-encode. Failures fall back to the original in the store. */
export function createNativeStudioThumbnailer(deps?: ImageDecodeDependencies): StudioAssetThumbnailer {
  return createStudioThumbnailer(mainImageDecodeDeps(deps));
}
